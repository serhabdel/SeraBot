//! The chat feed's windowing (v0.50 C1): only the rows near the viewport are
//! drawn, the rest stand in as two spacers of estimated height. The page
//! reports the first visible row; Rust keeps it as a message id so older pages
//! loading in front never move the window.

use super::*;

/// Rows that fill a viewport, as an upper bound.
pub const VIEWPORT_ROWS: usize = 24;
/// Extra rows drawn above and below the viewport.
pub const OVERSCAN_ROWS: usize = 16;
/// Height a row not on screen is assumed to have (px). Only the spacers use
/// it now: the page reports the first visible row by id, never from the
/// scroll offset, so a wrong estimate cannot move the window.
pub const EST_ROW_PX: usize = 96;
/// The page reports a new first row only after it moved this many rows, so a
/// scroll does not re-render the feed on every wheel tick.
pub const REPORT_STEP_ROWS: usize = 6;

/// One prepared transcript row, with what it is drawn with this time.
pub(super) struct RowView {
    pub(super) row: Rc<MsgView>,
    pub(super) class: String,
    pub(super) bot_meta: Option<(String, bool)>,
    pub(super) media: Vec<serabot_desktop::LibraryEntry>,
}

/// The slice of the transcript that is drawn: `start..end` of `total` rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedWindow {
    pub start: usize,
    pub end: usize,
    pub total: usize,
}

impl FeedWindow {
    #[cfg(test)]
    pub fn contains(&self, index: usize) -> bool {
        index >= self.start && index < self.end
    }

    /// Height of the stand-in for the rows above the window.
    pub fn top_spacer_px(&self) -> usize {
        self.start * EST_ROW_PX
    }

    /// Height of the stand-in for the rows below the window.
    pub fn bottom_spacer_px(&self) -> usize {
        (self.total - self.end) * EST_ROW_PX
    }
}

/// The rows to draw. While the reader follows the newest message the window is
/// the tail; otherwise it is centred on the first visible row (`anchor`).
/// With no anchor and not following, the window keeps its last known start
/// (`last_start`): a transcript reload must not drag the reader to the tail
/// just because the page has not reported a first visible row yet.
pub fn feed_window(
    total: usize,
    anchor: Option<usize>,
    following: bool,
    last_start: Option<usize>,
) -> FeedWindow {
    let size = VIEWPORT_ROWS + 2 * OVERSCAN_ROWS;
    if total <= size {
        return FeedWindow {
            start: 0,
            end: total,
            total,
        };
    }
    let start = match anchor {
        Some(index) if !following => index
            .saturating_sub(OVERSCAN_ROWS)
            .min(total.saturating_sub(size)),
        _ if !following => last_start
            .map(|start| start.min(total.saturating_sub(size)))
            .unwrap_or(total - size),
        _ => total - size,
    };
    FeedWindow {
        start,
        end: (start + size).min(total),
        total,
    }
}

/// Where the remembered first-visible message is now. `None` when it is gone
/// (another chat), which falls back to the tail.
pub fn anchor_index<'a>(ids: impl IntoIterator<Item = &'a str>, anchor: &str) -> Option<usize> {
    ids.into_iter().position(|id| id == anchor)
}

/// Whether a reported first row differs enough from the last one to redraw.
pub fn moved_enough(last: Option<usize>, reported: usize) -> bool {
    last.is_none_or(|last| last.abs_diff(reported) >= REPORT_STEP_ROWS)
}

/// Reports the first visible row to Rust, as its message id. The page finds
/// Parse a feed-window anchor report from the page (`"__idx:<n>"` when the
/// viewport scrolled into the top spacer above row 0 of the current window, or
/// a concrete message id). Returns `(index, id, bypass_move_step)`.
pub fn parse_feed_report<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    report: &str,
) -> Option<(usize, String, bool)> {
    let ids: Vec<&'a str> = ids.into_iter().collect();
    if ids.is_empty() {
        return None;
    }
    if let Some(raw) = report.strip_prefix("__idx:")
        && let Ok(parsed) = raw.trim().parse::<usize>()
    {
        let idx = parsed.min(ids.len() - 1);
        return Some((idx, ids[idx].to_owned(), idx == 0));
    }
    let idx = ids.iter().position(|id| *id == report)?;
    Some((idx, report.to_owned(), false))
}

/// Reports the first visible row to Rust, as its message id. The page finds
/// the first `.msg` (each carries `data-row-id`) whose bottom is on screen;
/// the top spacer is not used when any message row is in view, so normal
/// scrolling never drifts on variable row heights. When a fast scrollbar drag or
/// `Home` key jumps entirely inside the top spacer above all rendered rows, it
/// reports `__idx:<n>` proportionally so the virtual window slides up cleanly
/// instead of stalling on a blank spacer.
pub fn feed_window_js() -> String {
    r#"
(function () {
  if (window.__serabotFeedWindow) return;
  window.__serabotFeedWindow = true;
  let lastConv = '';
  let lastReport = '';
  let raf = 0;
  const compute = () => {
    raf = 0;
    const b = document.getElementById('messages');
    if (!b) return;
    const conv = b.dataset ? (b.dataset.conv || '') : '';
    if (conv !== lastConv) {
      lastConv = conv;
      lastReport = '';
    }
    const rect = b.getBoundingClientRect();
    const top = rect.top;
    const bottom = rect.bottom;
    const rows = b.querySelectorAll(':scope > .msg');
    const spacer = document.getElementById('feed-spacer-top');
    const spacerStart = spacer && spacer.dataset ? parseInt(spacer.dataset.start || '0', 10) : 0;
    const rowsBelowViewport = !rows.length || rows[0].getBoundingClientRect().top > bottom;
    let report = '';
    if (spacer && spacerStart > 0 && (b.scrollTop < spacer.offsetHeight && (rowsBelowViewport || b.scrollTop <= 48))) {
      const targetIdx = b.scrollTop <= 48
        ? 0
        : Math.max(0, Math.min(spacerStart - 1, Math.floor((b.scrollTop / Math.max(1, spacer.offsetHeight)) * spacerStart)));
      report = '__idx:' + targetIdx;
    } else {
      for (let k = 0; k < rows.length; k++) {
        if (rows[k].getBoundingClientRect().bottom > top) {
          report = (rows[k].dataset && rows[k].dataset.rowId) || '';
          break;
        }
      }
    }
    if (!report || report === lastReport) return;
    lastReport = report;
    if (window.__serabotFeedSink) window.__serabotFeedSink(report);
  };
  const schedule = () => { if (!raf) raf = requestAnimationFrame(compute); };
  const hook = () => {
    const b = document.getElementById('messages');
    if (!b) return;
    const conv = b.dataset ? (b.dataset.conv || '') : '';
    if (!b.__serabotFeedHooked) {
      b.__serabotFeedHooked = true;
      lastConv = conv;
      lastReport = '';
      b.addEventListener('scroll', schedule, { passive: true });
      new MutationObserver(() => {
        const c = b.dataset ? (b.dataset.conv || '') : '';
        if (c !== lastConv) {
          lastConv = c;
          lastReport = '';
        }
        const sp = document.getElementById('feed-spacer-top');
        const st = sp && sp.dataset ? parseInt(sp.dataset.start || '0', 10) : 0;
        if (sp && st > 0 && b.scrollTop < sp.offsetHeight) {
          schedule();
        }
      }).observe(b, { childList: true, attributes: true, attributeFilter: ['data-conv', 'data-start'] });
    } else if (conv !== lastConv) {
      lastConv = conv;
      lastReport = '';
    }
  };
  new MutationObserver(hook).observe(document.body, { childList: true, subtree: true });
  hook();
})();
"#
    .to_owned()
}

/// Starts the sink that receives the first visible row's id from the page.
pub const FEED_SINK_JS: &str = r#"
window.__serabotFeedSink = (value) => dioxus.send(value);
"#;

/// Maximum characters accepted by `Session::add_memory` (`MAX_MEMORY_CONTENT_CHARS`).
const MAX_PINNED_MEMORY_CHARS: usize = 4_000;

/// Prepare an assistant reply for `Session::add_memory`: strip disallowed
/// control characters, trim, and bound to `MAX_PINNED_MEMORY_CHARS`.
pub fn pin_memory_content(reply: &str) -> Option<String> {
    let cleaned: String = reply
        .trim()
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .take(MAX_PINNED_MEMORY_CHARS)
        .collect();
    let trimmed = cleaned.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_transcript_is_drawn_whole() {
        let w = feed_window(30, None, true, None);
        assert_eq!((w.start, w.end), (0, 30));
        assert_eq!(w.top_spacer_px() + w.bottom_spacer_px(), 0);
    }

    #[test]
    fn five_thousand_messages_keep_node_count_bounded() {
        let total = 5_000;
        let cap = VIEWPORT_ROWS + 2 * OVERSCAN_ROWS;
        // Following, and anchored at the top, the middle, the end and out of range.
        for (anchor, following) in [
            (None, true),
            (Some(0), false),
            (Some(2_500), false),
            (Some(4_999), false),
            (Some(9_999), false),
        ] {
            let w = feed_window(total, anchor, following, None);
            assert!(
                w.end - w.start <= cap,
                "{anchor:?} drew {} rows",
                w.end - w.start
            );
            assert!(w.end <= total);
            // Spacers stand in for the rest, so the scroll height stays whole.
            assert_eq!(
                w.top_spacer_px() + w.bottom_spacer_px() + (w.end - w.start) * EST_ROW_PX,
                total * EST_ROW_PX
            );
        }
        let tail = feed_window(total, None, true, None);
        assert_eq!(tail.end, total);
        assert_eq!(tail.bottom_spacer_px(), 0);
    }

    #[test]
    fn no_anchor_keeps_the_last_window_instead_of_the_tail() {
        // Scrolled up with no anchor reported yet: the window stays where it
        // was instead of jumping to the newest messages.
        let w = feed_window(5_000, None, false, Some(1_000));
        assert_eq!(w.start, 1_000);
        assert_eq!(w.end, 1_000 + VIEWPORT_ROWS + 2 * OVERSCAN_ROWS);
        // Following still takes the tail even with a last window remembered.
        let w = feed_window(5_000, None, true, Some(1_000));
        assert_eq!(w.end, 5_000);
        // A last start past the end (rows removed) clamps to the tail.
        let w = feed_window(5_000, None, false, Some(9_999));
        assert_eq!(w.end, 5_000);
        // No last window at all falls back to the tail.
        let w = feed_window(5_000, None, false, None);
        assert_eq!(w.end, 5_000);
    }

    #[test]
    fn anchor_stays_on_its_message_when_older_pages_load() {
        let page: Vec<String> = (100..400).map(|i| format!("m{i}")).collect();
        let first_visible = "m250";
        let before = anchor_index(page.iter().map(String::as_str), first_visible).unwrap();
        let w_before = feed_window(page.len(), Some(before), false, None);
        assert!(w_before.contains(before));

        // 100 older messages land in front.
        let mut grown: Vec<String> = (0..100).map(|i| format!("m{i}")).collect();
        grown.extend(page.iter().cloned());
        let after = anchor_index(grown.iter().map(String::as_str), first_visible).unwrap();
        let w_after = feed_window(grown.len(), Some(after), false, None);
        assert_eq!(after, before + 100);
        assert!(w_after.contains(after));
        // The same messages are drawn: the window moved with the ids.
        assert_eq!(grown[w_after.start], page[w_before.start]);
        assert_eq!(grown[w_after.end - 1], page[w_before.end - 1]);
    }

    #[test]
    fn unknown_anchor_is_none() {
        assert_eq!(anchor_index(["a", "b"], "z"), None);
    }

    #[test]
    fn reports_need_a_real_move() {
        assert!(moved_enough(None, 10));
        assert!(!moved_enough(Some(10), 12));
        assert!(moved_enough(Some(10), 10 + REPORT_STEP_ROWS));
        assert!(moved_enough(Some(30), 10));
    }

    #[test]
    fn parse_feed_report_handles_top_spacer_indices_and_row_ids() {
        let ids = ["m0", "m1", "m2", "m3"];
        assert_eq!(
            parse_feed_report(ids, "__idx:0"),
            Some((0, "m0".to_owned(), true))
        );
        assert_eq!(
            parse_feed_report(ids, "__idx:2"),
            Some((2, "m2".to_owned(), false))
        );
        assert_eq!(
            parse_feed_report(ids, "__idx:99"),
            Some((3, "m3".to_owned(), false))
        );
        assert_eq!(
            parse_feed_report(ids, "m1"),
            Some((1, "m1".to_owned(), false))
        );
        assert_eq!(parse_feed_report(ids, "missing"), None);
        assert_eq!(parse_feed_report(Vec::<&str>::new(), "__idx:0"), None);
    }

    #[test]
    fn bridge_reports_row_ids_from_visible_rows_and_handles_top_spacer_jump() {
        let js = feed_window_js();
        assert!(js.contains("dataset.rowId"));
        assert!(js.contains("getBoundingClientRect().bottom > top"));
        assert!(js.contains("__serabotFeedSink(report)"));
        assert!(js.contains("__idx:"));
        assert!(
            !js.contains("scrollTop / 96") && !js.contains("EST_ROW_PX"),
            "normal scrolling never derives anchors from fixed EST_ROW_PX division"
        );
    }
}
