//! Chat message-list scroll: stick-to-bottom while streaming, reduced motion,
//! and small JS bridges the WebView runs. The page owns the follow state and
//! reports changes; Rust does not recompute it from scroll positions.

/// Pixels from the bottom of the list that still count as "at bottom".
pub const STICK_BOTTOM_PX: f64 = 80.0;

/// Whether the scroll position is within [`STICK_BOTTOM_PX`] of the bottom.
pub fn near_bottom(scroll_height: f64, scroll_top: f64, client_height: f64) -> bool {
    (scroll_height - scroll_top - client_height) < STICK_BOTTOM_PX
}

/// A cheap fingerprint of what the transcript shows: row count, the last
/// message (id and length, so streamed tokens count) and the activity steps.
/// Two equal marks mean nothing grew, so the view must not re-pin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptMark {
    pub count: usize,
    pub tail: Option<(String, usize)>,
    pub steps: usize,
    pub step_tail: Option<(String, usize)>,
    /// Id of the oldest row. A change with more rows means "Load earlier"
    /// put rows in front, which must not read as new messages.
    pub head: Option<String>,
}

/// Whether older rows were put in front of the transcript since `previous`.
/// A first mark (no head yet) and a switch of chats never count.
pub fn rows_prepended(previous: &TranscriptMark, now: &TranscriptMark) -> bool {
    previous.head.is_some() && previous.head != now.head && now.count > previous.count
}

/// Remember where the list is before older rows are added in front.
pub const ANCHOR_CAPTURE_JS: &str = "window.__serabotAnchorCapture?.();";

/// Keep the row the reader was looking at in place after rows were added in
/// front. Runs after the new rows have been laid out.
pub const ANCHOR_RESTORE_JS: &str =
    "requestAnimationFrame(() => requestAnimationFrame(() => window.__serabotAnchorRestore?.()));";

/// Move focus inside a message toolbar: `next`, `prev`, `first` or `last`.
pub fn toolbar_move_js(direction: &str) -> String {
    let direction = match direction {
        "next" | "prev" | "first" | "last" => direction,
        _ => "next",
    };
    format!("window.__serabotToolbarMove?.('{direction}');")
}

/// Whether the open conversation is a different one from the one the view last
/// set itself up for. The view re-runs its effects on every session write, so
/// per-conversation resets must be gated on this, not run unconditionally.
pub fn conversation_switched(current: &str, seen: &str) -> bool {
    current != seen
}

/// Whether a `tail_opt_id` (`opt-*` user bubble) should trigger a forced scroll
/// pin right now. Only the FIRST observation of a new `opt-*` id forces a jump;
/// subsequent polling/SSE ticks while waiting must not force-pin again or the
/// reader is locked at the bottom and cannot scroll up.
pub fn is_new_own_send(tail_opt_id: Option<&str>, last_pinned_opt: Option<&str>) -> bool {
    matches!(tail_opt_id, Some(id) if last_pinned_opt != Some(id))
}

/// Whether the chat view should call the scroll pin bridge after a transcript or
/// activity change, and whether to force stick-to-bottom.
///
/// Only the owner's own send forces a jump. A first load does NOT force a
/// pin: the JS bridge may hold a saved non-following position for this chat
/// (`pending` restore in [`CHAT_SCROLL_BRIDGE_JS`]), and a forced pin would
/// clear it and drag the reader to the bottom. The bridge already snaps to
/// the bottom on a fresh conversation with no saved position, so a soft pin
/// here is enough. Streaming growth pins softly: the bridge follows only
/// while it still knows the reader is at the bottom, so scrolling up is
/// never overridden by a stale Rust-side flag.
pub fn transcript_pin_action(
    previous_count: usize,
    count: usize,
    own_send: bool,
    streaming_growth: bool,
) -> Option<bool> {
    let force_pin = own_send;
    if force_pin || count != previous_count || streaming_growth {
        Some(force_pin)
    } else {
        None
    }
}

/// Pin or refresh the message list when transcript rows grow (streaming tokens).
pub fn pin_messages_js(force: bool) -> String {
    format!(
        "window.__serabotPinMessages?.({});",
        if force { "true" } else { "false" }
    )
}

/// Softly pin the message list when an inline preview or card expands.
pub const PIN_ON_GROW_JS: &str = "window.__serabotPinMessages?.(false);";

/// Jump to the newest message and resume following. Instant on purpose: a
/// smooth scroll toward a moving target (a reply still streaming) stops short
/// and fights the follow logic, which was the "unstable" jump button.
pub const SCROLL_TO_BOTTOM_JS: &str = "window.__serabotJumpToLatest?.();";

/// Jump to a specific message id inside the transcript, immediately turning off
/// JS follow mode so streaming growth cannot snap back to the bottom while
/// the virtualized window centers on the target row.
pub fn jump_to_message_js(id: &str) -> Option<String> {
    serde_json::to_string(id)
        .ok()
        .map(|id_json| format!("window.__serabotJumpToMessage?.({id_json});"))
}

/// Starts the sink that receives follow-state changes from the page. Follow
/// state is owned by the bridge below and reported only when it changes, so
/// Rust never derives it from scroll positions (which arrive late and, while a
/// reply streams, read as "far from the bottom" and flicker the pill).
pub const FOLLOW_SINK_JS: &str = r#"
window.__serabotFollowSink = (value) => dioxus.send(value);
window.__serabotResync?.();
"#;

/// Whether a scroll that moved the list up should be read as the reader
/// scrolling away. Programmatic pins only ever move down, and a list that
/// shrank (a panel collapsed) clamps `scrollTop` without any reader input, so
/// neither counts. Mirrors the bridge below.
pub fn is_reader_scroll_up(previous_top: f64, top: f64, previous_height: f64, height: f64) -> bool {
    top < previous_top - 1.0 && height >= previous_height
}

/// Keeps the message list following the newest content while the reader has
/// not scrolled away, and tells Rust only when that state changes.
///
/// - Follow turns OFF only on reader intent: wheel up, touch drag, a key that
///   scrolls up, or a scrollbar drag that moves the list up. Content growth
///   never turns it off.
/// - Follow turns ON when a 1px sentinel at the end of the list is visible
///   (IntersectionObserver, 80px margin) or on an explicit jump.
/// - While following, growth (ResizeObserver on the rows, MutationObserver on
///   the list) snaps to the bottom once per frame. No easing chase to lag
///   behind a fast stream.
pub const CHAT_SCROLL_BRIDGE_JS: &str = r#"
(function () {
  if (window.__serabotChatScroll) return;
  window.__serabotChatScroll = true;
  const BOTTOM = 80;
  let follow = true;
  let reported = null;
  let lastTop = 0;
  let lastHeight = 0;
  let raf = 0;
  const seen = new WeakSet();
  // Where the reader was in each chat they scrolled away from (kept while the
  // app runs). `pending` restores one after the transcript has loaded.
  const saved = {};
  let pending = null;
  // Scroll position taken just before older rows were added in front.
  let anchor = null;

  let activeConv = '';
  const box = () => document.getElementById('messages');
  const convOf = (b) => (b && b.dataset && b.dataset.conv) || '';

  // Put a remembered position back once the page is tall enough; wait while the
  // transcript is still empty so network history arrival has time to render.
  // There is no cap on waiting for the first rows: history can take a while
  // to arrive, and capping the wait dropped the
  // restore and left the reader at the bottom instead. Once rows exist, the
  // restore waits at most 40 frames for the page to grow tall enough, then
  // puts the position back anyway.
  const tryRestore = () => {
    const b = box();
    if (!b || !pending) return;
    if (convOf(b) !== pending.conv) {
      pending = null;
      return;
    }
    const hasRows = b.querySelector(':scope > .msg') !== null;
    if (hasRows) pending.tries += 1;
    const room = b.scrollHeight - b.clientHeight;
    if ((hasRows && room >= pending.top) || pending.tries > 40) {
      b.scrollTop = Math.min(pending.top, Math.max(0, room));
      lastTop = b.scrollTop;
      lastHeight = b.scrollHeight;
      pending = null;
    }
  };

  const report = () => {
    if (reported === follow) return;
    reported = follow;
    const b = box();
    if (b) b.dataset.stick = follow ? '1' : '0';
    if (window.__serabotFollowSink) window.__serabotFollowSink(follow);
  };

  const snap = () => {
    const b = box();
    if (!b) return;
    b.scrollTop = b.scrollHeight;
    lastTop = b.scrollTop;
    lastHeight = b.scrollHeight;
  };

  const setFollow = (value) => {
    follow = value;
    report();
  };

  const syncConv = (b, forcedConv) => {
    if (!b) return false;
    const nextConv = typeof forcedConv === 'string' ? forcedConv : convOf(b);
    if (nextConv === activeConv) return false;
    activeConv = nextConv;
    anchor = null;
    lastTop = 0;
    lastHeight = b.scrollHeight;
    const memory = saved[nextConv];
    if (memory && memory.stick === false) {
      pending = { conv: nextConv, top: memory.top, tries: 0 };
      follow = false;
    } else {
      pending = null;
      follow = true;
      snap();
    }
    reported = null;
    report();
    return true;
  };

  const schedule = () => {
    if (raf) return;
    raf = requestAnimationFrame(() => {
      raf = 0;
      rove();
      const b = box();
      if (b) syncConv(b);
      if (pending) {
        tryRestore();
        return;
      }
      if (follow) snap();
    });
  };

  // One tab stop per message toolbar; arrow keys move inside it.
  const rove = () => {
    document.querySelectorAll('.msg-actions').forEach((bar) => {
      const buttons = bar.querySelectorAll('button.msg-action');
      buttons.forEach((b) => {
        if (!b.dataset.r) {
          b.dataset.r = '1';
          b.tabIndex = -1;
        }
      });
      if (buttons.length && !bar.querySelector('button.msg-action[tabindex="0"]')) {
        buttons[0].tabIndex = 0;
      }
    });
  };

  window.__serabotToolbarMove = (direction) => {
    const current = document.activeElement;
    const bar = current && current.closest ? current.closest('.msg-actions') : null;
    if (!bar) return;
    const buttons = Array.from(bar.querySelectorAll('button.msg-action:not([disabled])'));
    if (!buttons.length) return;
    let index = buttons.indexOf(current);
    if (direction === 'first') index = 0;
    else if (direction === 'last') index = buttons.length - 1;
    else if (direction === 'prev') index = index <= 0 ? buttons.length - 1 : index - 1;
    else index = index < 0 || index >= buttons.length - 1 ? 0 : index + 1;
    bar.querySelectorAll('button.msg-action').forEach((b) => { b.tabIndex = -1; });
    buttons[index].tabIndex = 0;
    buttons[index].focus();
  };

  window.__serabotAnchorCapture = () => {
    const b = box();
    if (!b) return;
    anchor = { height: b.scrollHeight, top: b.scrollTop };
  };

  window.__serabotAnchorRestore = () => {
    const b = box();
    if (!b || !anchor) return;
    b.scrollTop = anchor.top + (b.scrollHeight - anchor.height);
    lastTop = b.scrollTop;
    lastHeight = b.scrollHeight;
    anchor = null;
  };

  window.__serabotOnConvSwitch = (conv) => {
    const b = box();
    if (b) {
      syncConv(b, conv);
      schedule();
    }
  };

  window.__serabotResync = () => {
    reported = null;
    report();
  };

  window.__serabotPinMessages = (force) => {
    if (force) {
      pending = null;
      follow = true;
      snap();
      report();
      return;
    }
    if (pending) {
      schedule();
      return;
    }
    schedule();
  };

  window.__serabotJumpToLatest = () => {
    pending = null;
    anchor = null;
    follow = true;
    snap();
    report();
  };

  window.__serabotJumpToMessage = (id) => {
    pending = null;
    follow = false;
    report();
    requestAnimationFrame(() => requestAnimationFrame(() => {
      const b = box();
      const rows = document.querySelectorAll('.msg[data-row-id], [data-msg-id]');
      let el = null;
      for (let i = 0; i < rows.length; i++) {
        const r = rows[i];
        if (r.dataset && (r.dataset.rowId === id || r.dataset.msgId === id)) {
          el = r;
          break;
        }
      }
      if (!el) return;
      el.scrollIntoView({ behavior: 'smooth', block: 'center' });
      el.classList.remove('msg-jump-flash');
      void el.offsetWidth;
      el.classList.add('msg-jump-flash');
      setTimeout(() => el.classList.remove('msg-jump-flash'), 1150);
      if (b) {
        lastTop = b.scrollTop;
        lastHeight = b.scrollHeight;
        saved[convOf(b)] = { top: b.scrollTop, stick: false };
      }
    }));
  };

  const away = () => setFollow(false);

  const hook = () => {
    const b = box();
    if (!b) return;
    if (!b.__serabotHooked) {
      b.__serabotHooked = true;
      activeConv = '';
      syncConv(b);
      b.addEventListener('wheel', (e) => { if (e.deltaY < 0) away(); }, { passive: true });
      b.addEventListener('touchmove', away, { passive: true });
      b.addEventListener('keydown', (e) => {
        if (e.key === 'PageUp' || e.key === 'ArrowUp' || e.key === 'Home') away();
      });
      b.addEventListener('scroll', () => {
        const top = b.scrollTop;
        const height = b.scrollHeight;
        const dist = height - top - b.clientHeight;
        if (top < lastTop - 1 && height >= lastHeight) {
          setFollow(false);
        } else if (dist <= BOTTOM) {
          setFollow(true);
        } else if (!follow && dist > BOTTOM) {
          setFollow(false);
        }
        lastTop = top;
        lastHeight = height;
        if (!pending) saved[convOf(b)] = { top: top, stick: follow };
      }, { passive: true });
      b.addEventListener('toggle', (e) => {
        const t = e.target;
        if (!t || !t.open) return;
        requestAnimationFrame(() => {
          const br = b.getBoundingClientRect();
          const tr = t.getBoundingClientRect();
          if (tr.bottom > br.bottom - 16) {
            t.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
          }
        });
      }, true);
      const io = new IntersectionObserver((entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) setFollow(true);
        }
      }, { root: b, rootMargin: '0px 0px ' + BOTTOM + 'px 0px' });
      b.__serabotIo = io;
    } else {
      syncConv(b);
    }
    const sentinel = document.getElementById('messages-end');
    if (sentinel && !seen.has(sentinel)) {
      seen.add(sentinel);
      b.__serabotIo.observe(sentinel);
    }
    for (const child of b.children) {
      if (child.id === 'feed-spacer-top' || child.id === 'feed-spacer-bottom') continue;
      if (!seen.has(child)) {
        seen.add(child);
        ro.observe(child);
      }
    }
  };

  const ro = new ResizeObserver(() => schedule());
  const mo = new MutationObserver(() => {
    hook();
    schedule();
  });
  const attach = () => {
    const b = box();
    if (!b || b.__serabotWatched) return;
    b.__serabotWatched = true;
    mo.observe(b, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ['data-conv']
    });
    ro.observe(b);
    hook();
    schedule();
  };
  attach();
  new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_bottom_uses_shared_threshold() {
        let client = 400.0;
        let height = 1200.0;
        assert!(!near_bottom(height, 0.0, client));
        assert!(near_bottom(height, height - client - 79.0, client));
        assert!(!near_bottom(height, height - client - 81.0, client));
        assert!(near_bottom(height, height - client, client));
    }

    #[test]
    fn pin_script_matches_bridge_entrypoint() {
        assert_eq!(
            pin_messages_js(true),
            "window.__serabotPinMessages?.(true);"
        );
        assert_eq!(
            pin_messages_js(false),
            "window.__serabotPinMessages?.(false);"
        );
    }

    #[test]
    fn bridge_installs_once_and_exposes_its_entrypoints() {
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotChatScroll"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotPinMessages"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotJumpToLatest"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotResync"));
        assert!(SCROLL_TO_BOTTOM_JS.contains("__serabotJumpToLatest"));
        assert!(FOLLOW_SINK_JS.contains("dioxus.send"));
    }

    #[test]
    fn bridge_uses_a_sentinel_and_the_shared_threshold() {
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("IntersectionObserver"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("messages-end"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("const BOTTOM = 80"));
        assert_eq!(STICK_BOTTOM_PX, 80.0);
    }

    #[test]
    fn bridge_follows_growth_without_an_easing_chase() {
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("new ResizeObserver"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("new MutationObserver"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("b.scrollTop = b.scrollHeight"));
        assert!(!CHAT_SCROLL_BRIDGE_JS.contains("CHASE"));
        // The jump is instant: a smooth scroll to a moving target stops short.
        assert!(!SCROLL_TO_BOTTOM_JS.contains("smooth"));
    }

    #[test]
    fn bridge_disengages_only_on_reader_intent() {
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("'wheel'"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("'touchmove'"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("top < lastTop - 1 && height >= lastHeight"));
    }

    #[test]
    fn reader_scroll_up_is_told_apart_from_growth_and_shrink() {
        // The reader moved up in a list of the same size.
        assert!(is_reader_scroll_up(900.0, 600.0, 1500.0, 1500.0));
        // A pin moves down.
        assert!(!is_reader_scroll_up(600.0, 900.0, 1500.0, 1500.0));
        // Streaming grew the list; the position did not move up.
        assert!(!is_reader_scroll_up(900.0, 900.0, 1500.0, 1700.0));
        // A panel collapsed: the browser clamped scrollTop, the reader did nothing.
        assert!(!is_reader_scroll_up(900.0, 700.0, 1500.0, 1300.0));
        // One-pixel rounding is not a scroll.
        assert!(!is_reader_scroll_up(900.0, 899.5, 1500.0, 1500.0));
    }

    #[test]
    fn near_bottom_after_list_grows_while_pinned() {
        let client = 400.0;
        let top = 800.0;
        assert!(near_bottom(1200.0, top, client));
        assert!(near_bottom(2400.0, top + 1200.0, client));
        assert!(!near_bottom(2400.0, top, client));
    }

    #[test]
    fn streaming_growth_pins_softly_and_never_forces() {
        // The bridge decides from its own stick state; Rust must not force it
        // from a flag that can be stale after a scroll-up.
        assert_eq!(transcript_pin_action(3, 3, false, true), Some(false));
    }

    #[test]
    fn transcript_pin_skips_when_nothing_grew() {
        assert_eq!(transcript_pin_action(3, 3, false, false), None);
    }

    #[test]
    fn transcript_pin_on_new_row_is_soft() {
        assert_eq!(transcript_pin_action(3, 4, false, false), Some(false));
    }

    #[test]
    fn own_send_forces_a_jump_first_load_does_not() {
        assert_eq!(transcript_pin_action(3, 4, true, false), Some(true));
        // A first load is a soft pin at most: the bridge may be restoring a
        // saved non-following position, and a force would clear it.
        assert_eq!(transcript_pin_action(0, 5, false, false), Some(false));
        assert_eq!(transcript_pin_action(0, 0, false, false), None);
    }

    #[test]
    fn an_unchanged_mark_is_not_growth() {
        // Regression: any session write used to count as "streaming growth".
        let mark = TranscriptMark {
            count: 4,
            tail: Some(("m4".into(), 120)),
            steps: 1,
            step_tail: Some(("c1".into(), 8)),
            head: Some("m1".into()),
        };
        assert_eq!(mark, mark.clone());
        let mut grown = mark.clone();
        grown.tail = Some(("m4".into(), 125));
        assert_ne!(mark, grown, "a streamed token changes the mark");
        let mut stepped = mark.clone();
        stepped.steps = 2;
        assert_ne!(mark, stepped);
    }

    #[test]
    fn older_rows_in_front_are_told_apart_from_new_messages() {
        let before = TranscriptMark {
            count: 100,
            head: Some("m100".into()),
            ..TranscriptMark::default()
        };
        let paged = TranscriptMark {
            count: 150,
            head: Some("m50".into()),
            ..TranscriptMark::default()
        };
        assert!(rows_prepended(&before, &paged));
        // A new message at the end keeps the head.
        let appended = TranscriptMark {
            count: 101,
            head: Some("m100".into()),
            ..TranscriptMark::default()
        };
        assert!(!rows_prepended(&before, &appended));
        // The first load has no head yet.
        assert!(!rows_prepended(&TranscriptMark::default(), &paged));
        // A shorter list (a conversation switch) is not paging.
        let shorter = TranscriptMark {
            count: 3,
            head: Some("x1".into()),
            ..TranscriptMark::default()
        };
        assert!(!rows_prepended(&before, &shorter));
    }

    #[test]
    fn toolbar_and_anchor_bridges_are_wired() {
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotToolbarMove"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotAnchorCapture"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("window.__serabotAnchorRestore"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("tabIndex = -1"));
        assert_eq!(
            toolbar_move_js("next"),
            "window.__serabotToolbarMove?.('next');"
        );
        // Anything else is not spliced into the script.
        assert_eq!(
            toolbar_move_js("');alert(1);//"),
            "window.__serabotToolbarMove?.('next');"
        );
        assert!(ANCHOR_RESTORE_JS.contains("__serabotAnchorRestore"));
    }

    #[test]
    fn switch_is_detected_only_on_a_different_conversation() {
        assert!(!conversation_switched("dir:main", "dir:main"));
        assert!(conversation_switched("dir:legal", "dir:main"));
    }

    #[test]
    fn bridge_restore_waits_for_history_without_a_frame_cap() {
        // While the transcript is still empty the restore must not give up:
        // no waitTries counter on the pending restore.
        assert!(!CHAT_SCROLL_BRIDGE_JS.contains("waitTries"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("pending.tries > 40"));
    }

    #[test]
    fn force_pin_and_jump_to_latest_clear_pending_restore() {
        let pin_start = CHAT_SCROLL_BRIDGE_JS
            .find("window.__serabotPinMessages")
            .expect("pin handler exists");
        let jump_start = CHAT_SCROLL_BRIDGE_JS
            .find("window.__serabotJumpToLatest")
            .expect("jump handler exists");
        let pin_block = &CHAT_SCROLL_BRIDGE_JS[pin_start..jump_start];
        assert!(pin_block.contains("if (force) {\n      pending = null;"));
        let jump_end = CHAT_SCROLL_BRIDGE_JS[jump_start..]
            .find("};")
            .expect("jump handler closes");
        let jump_block = &CHAT_SCROLL_BRIDGE_JS[jump_start..jump_start + jump_end];
        assert!(jump_block.contains("pending = null;"));
    }

    #[test]
    fn bridge_reveals_expanded_details_and_resumes_follow_at_bottom() {
        assert_eq!(PIN_ON_GROW_JS, "window.__serabotPinMessages?.(false);");
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("dist <= BOTTOM"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("addEventListener('toggle'"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("scrollIntoView"));
    }

    #[test]
    fn new_own_send_forces_pin_only_once_per_opt_id() {
        assert!(!is_new_own_send(None, None));
        // First tick seeing opt-1 forces a jump once.
        assert!(is_new_own_send(Some("opt-1"), None));
        // Subsequent polling ticks while opt-1 stays pending do NOT force-pin again.
        assert!(!is_new_own_send(Some("opt-1"), Some("opt-1")));
        // Once opt-1 clears and a later opt-2 appears, opt-2 forces once.
        assert!(!is_new_own_send(None, Some("opt-1")));
        assert!(is_new_own_send(Some("opt-2"), None));
    }

    #[test]
    fn jump_to_message_disengages_follow_before_scrolling() {
        assert_eq!(
            jump_to_message_js("msg-42"),
            Some("window.__serabotJumpToMessage?.(\"msg-42\");".to_owned())
        );
        let start = CHAT_SCROLL_BRIDGE_JS
            .find("window.__serabotJumpToMessage")
            .expect("jump-to-message handler exists");
        let end = CHAT_SCROLL_BRIDGE_JS[start..]
            .find("};")
            .expect("jump-to-message handler closes");
        let block = &CHAT_SCROLL_BRIDGE_JS[start..start + end];
        assert!(block.contains("pending = null;"));
        assert!(block.contains("follow = false;"));
        assert!(block.contains("report();"));
        assert!(CHAT_SCROLL_BRIDGE_JS.contains("anchor = null;\n    follow = true;"));
    }
}
