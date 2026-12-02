//! Long-chat turn index ("Indice Scroller") for navigating large
//! transcripts in one click or hover preview (v0.74.47).
//!
//! Pure data structures and sampling logic live here so every rule is
//! unit-tested without a WebView.

use std::collections::HashSet;

/// Minimum number of user turns before the right-edge indice scroller appears.
pub const MIN_INDEX_ENTRIES: usize = 3;

/// Maximum number of individual tick marks rendered along the collapsed rail.
/// Larger conversations still show all turns inside the expandable Index Card.
pub const MAX_RAIL_TICKS: usize = 48;

/// Maximum characters kept in a turn preview snippet.
const MAX_PREVIEW_CHARS: usize = 56;

/// Minimal borrowed view of one transcript row for index construction.
#[derive(Clone, Copy, Debug)]
pub struct IndexRowInput<'a> {
    pub id: &'a str,
    pub is_user: bool,
    pub content: &'a str,
    pub stamp: &'a str,
    pub pinned: bool,
}

/// One entry in the conversation turn index (one per owner prompt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    /// 1-based prompt ordinal (`1..=N`).
    pub ordinal: usize,
    /// Index of this message in the transcript `messages` slice.
    pub row_index: usize,
    /// Message id (`data-row-id`) to scroll/anchor to.
    pub message_id: String,
    /// Single-line sanitized snippet of the owner prompt.
    pub preview: String,
    /// Display timestamp for the prompt.
    pub stamp: String,
    /// True when the prompt or any reply before the next prompt is pinned.
    pub pinned: bool,
}

/// Build a turn index from transcript rows (one entry per user message).
/// Any pinned reply between two user prompts marks its parent prompt as pinned.
pub fn build_index<'a>(
    rows: impl IntoIterator<Item = IndexRowInput<'a>>,
    pinned_ids: &HashSet<&str>,
) -> Vec<IndexEntry> {
    let mut entries: Vec<IndexEntry> = Vec::new();
    for (row_index, row) in rows.into_iter().enumerate() {
        let is_pinned = row.pinned || pinned_ids.contains(row.id);
        if row.is_user {
            let ordinal = entries.len() + 1;
            entries.push(IndexEntry {
                ordinal,
                row_index,
                message_id: row.id.to_owned(),
                preview: sanitize_preview(row.content, ordinal),
                stamp: row.stamp.trim().to_owned(),
                pinned: is_pinned,
            });
        } else if is_pinned && let Some(last) = entries.last_mut() {
            last.pinned = true;
        }
    }
    entries
}

/// Which `entries` index is currently active based on the first visible
/// transcript row (`reported_row`) or whether the reader is following the tail.
pub fn active_entry_index(
    entries: &[IndexEntry],
    reported_row: Option<usize>,
    at_bottom: bool,
) -> Option<usize> {
    if entries.is_empty() {
        return None;
    }
    if at_bottom {
        return Some(entries.len() - 1);
    }
    let Some(row) = reported_row else {
        return Some(entries.len() - 1);
    };
    let mut best = 0usize;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.row_index <= row {
            best = idx;
        } else {
            break;
        }
    }
    Some(best)
}

/// Select up to [`MAX_RAIL_TICKS`] indices into `entries` for the visual rail,
/// always preserving the first, last, active, and pinned entries.
pub fn rail_ticks(entries: &[IndexEntry], active: Option<usize>) -> Vec<usize> {
    let len = entries.len();
    if len <= MAX_RAIL_TICKS {
        return (0..len).collect();
    }
    let mut keep = vec![false; len];
    keep[0] = true;
    keep[len - 1] = true;
    if let Some(a) = active.filter(|&a| a < len) {
        keep[a] = true;
    }
    for (idx, entry) in entries.iter().enumerate() {
        if entry.pinned {
            keep[idx] = true;
        }
    }
    let current = keep.iter().filter(|&&k| k).count();
    if current < MAX_RAIL_TICKS {
        let remaining = MAX_RAIL_TICKS - current;
        let step = (len as f64) / (remaining as f64 + 1.0);
        for k in 1..=remaining {
            let idx = ((k as f64) * step).round() as usize;
            if idx < len {
                keep[idx] = true;
            }
        }
    }
    let mut out: Vec<usize> = keep
        .into_iter()
        .enumerate()
        .filter_map(|(idx, k)| k.then_some(idx))
        .collect();
    if out.len() > MAX_RAIL_TICKS {
        // Keep first, last, active, and evenly thin the rest if many pins exist.
        let active_idx = active.filter(|&a| a < len);
        let mut trimmed = Vec::with_capacity(MAX_RAIL_TICKS);
        let stride = (out.len() as f64) / (MAX_RAIL_TICKS as f64);
        for k in 0..MAX_RAIL_TICKS {
            let pos = ((k as f64) * stride).floor() as usize;
            trimmed.push(out[pos.min(out.len() - 1)]);
        }
        if let Some(a) = active_idx
            && !trimmed.contains(&a)
            && trimmed.len() > 2
        {
            let mid = trimmed.len() / 2;
            trimmed[mid] = a;
        }
        trimmed[0] = 0;
        if let Some(last) = trimmed.last_mut() {
            *last = len - 1;
        }
        trimmed.sort_unstable();
        trimmed.dedup();
        out = trimmed;
    }
    out
}

/// Filter `entries` indices by case-insensitive substring match against preview,
/// stamp, or `#N` ordinal.
pub fn filter_entries(entries: &[IndexEntry], query: &str) -> Vec<usize> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return (0..entries.len()).collect();
    }
    let num_needle = needle.strip_prefix('#').unwrap_or(&needle);
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            entry.preview.to_ascii_lowercase().contains(&needle)
                || entry.stamp.to_ascii_lowercase().contains(&needle)
                || entry.ordinal.to_string() == num_needle
        })
        .map(|(idx, _)| idx)
        .collect()
}

fn sanitize_preview(raw: &str, ordinal: usize) -> String {
    let mut cleaned = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Attached:")
            || trimmed.starts_with("[Attached")
        {
            continue;
        }
        let no_md = trimmed.trim_start_matches(['#', '>', '-', '*', '`']).trim();
        if no_md.is_empty() {
            continue;
        }
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        cleaned.push_str(no_md);
        if cleaned.chars().count() >= MAX_PREVIEW_CHARS {
            break;
        }
    }
    let collapsed: String = cleaned
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return format!("Turn #{ordinal}");
    }
    let count = collapsed.chars().count();
    if count <= MAX_PREVIEW_CHARS {
        collapsed
    } else {
        let mut out: String = collapsed.chars().take(MAX_PREVIEW_CHARS - 1).collect();
        out.push('\u{2026}');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row<'a>(id: &'a str, is_user: bool, content: &'a str, pinned: bool) -> IndexRowInput<'a> {
        IndexRowInput {
            id,
            is_user,
            content,
            stamp: "10:15",
            pinned,
        }
    }

    #[test]
    fn builds_turn_index_with_pinned_reply_attribution_and_clean_snippets() {
        let rows = vec![
            row(
                "m1",
                true,
                "## Hello\nAttached: file.pdf\nAnalyze Q3 revenue",
                false,
            ),
            row("m2", false, "Sure, here is the breakdown.", true),
            row("m3", true, "   ", false),
            row("m4", false, "Empty prompt reply", false),
            row(
                "m5",
                true,
                "Now summarize the risks in 3 bullet points please",
                false,
            ),
        ];
        let pinned_ids = HashSet::new();
        let entries = build_index(rows, &pinned_ids);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].ordinal, 1);
        assert_eq!(entries[0].row_index, 0);
        assert_eq!(entries[0].preview, "Hello Analyze Q3 revenue");
        assert!(entries[0].pinned, "pinned reply marks parent prompt");
        assert_eq!(entries[1].preview, "Turn #2");
        assert!(!entries[1].pinned);
        assert_eq!(entries[2].row_index, 4);
    }

    #[test]
    fn active_entry_tracks_scroll_and_at_bottom() {
        let rows = vec![
            row("u1", true, "First", false),
            row("a1", false, "Reply 1", false),
            row("u2", true, "Second", false),
            row("a2", false, "Reply 2", false),
            row("u3", true, "Third", false),
        ];
        let entries = build_index(rows, &HashSet::new());
        assert_eq!(active_entry_index(&entries, Some(0), false), Some(0));
        assert_eq!(active_entry_index(&entries, Some(3), false), Some(1));
        assert_eq!(active_entry_index(&entries, Some(0), true), Some(2));
        assert_eq!(active_entry_index(&entries, None, false), Some(2));
    }

    #[test]
    fn rail_ticks_bounds_to_cap_and_preserves_first_last_active_and_pinned() {
        let rows: Vec<IndexRowInput<'_>> = (0..200)
            .map(|i| {
                let id = Box::leak(format!("m{i}").into_boxed_str());
                let content = Box::leak(format!("Prompt number {i}").into_boxed_str());
                row(id, true, content, i == 77)
            })
            .collect();
        let entries = build_index(rows, &HashSet::new());
        let ticks = rail_ticks(&entries, Some(123));
        assert!(ticks.len() <= MAX_RAIL_TICKS);
        assert_eq!(ticks.first().copied(), Some(0));
        assert_eq!(ticks.last().copied(), Some(199));
        assert!(ticks.contains(&77));
        assert!(ticks.contains(&123));
    }

    #[test]
    fn filter_entries_matches_text_and_ordinal() {
        let rows = vec![
            row("u1", true, "Setup invoice parser", false),
            row("u2", true, "Fix budget sheet", false),
            row("u3", true, "Deploy release", false),
        ];
        let entries = build_index(rows, &HashSet::new());
        assert_eq!(filter_entries(&entries, "budget"), vec![1]);
        assert_eq!(filter_entries(&entries, "#3"), vec![2]);
        assert_eq!(filter_entries(&entries, ""), vec![0, 1, 2]);
    }
}
