//! Pillar 3 (0.75.4): Unified Cross-Channel Triage Lane & Idempotent Delivery.
//!
//! One calm, deterministic lane across Mail, allowlisted WhatsApp 1:1 threads
//! and Telegram. Everything here is pure, UID-scoped data shaping: the triage
//! lane NEVER sends anything on its own — every outbound effect still routes
//! through `gateway` approvals. Persistence lives in [`crate::store_triage`].

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::util::sha256_hex;

// ---------------------------------------------------------------- channels --
pub const CHANNEL_MAIL: &str = "mail";
pub const CHANNEL_WHATSAPP: &str = "whatsapp";
pub const CHANNEL_TELEGRAM: &str = "telegram";

pub fn is_valid_channel(channel: &str) -> bool {
    matches!(channel, CHANNEL_MAIL | CHANNEL_WHATSAPP | CHANNEL_TELEGRAM)
}

// ---------------------------------------------------------------- urgency --
pub const URGENCY_CRITICAL: &str = "critical";
pub const URGENCY_ELEVATED: &str = "elevated";
pub const URGENCY_STANDARD: &str = "standard";

pub fn is_valid_urgency(urgency: &str) -> bool {
    matches!(
        urgency,
        URGENCY_CRITICAL | URGENCY_ELEVATED | URGENCY_STANDARD
    )
}

/// Lower rank = more urgent. Unknown values sort last (safest default).
pub fn urgency_rank(urgency: &str) -> u8 {
    match urgency {
        URGENCY_CRITICAL => 0,
        URGENCY_ELEVATED => 1,
        URGENCY_STANDARD => 2,
        _ => 3,
    }
}

// ------------------------------------------------------- triage item status --
pub const STATUS_OPEN: &str = "open";
pub const STATUS_SNOOZED: &str = "snoozed";
pub const STATUS_ARCHIVED: &str = "archived";

pub fn is_valid_triage_status(status: &str) -> bool {
    matches!(status, STATUS_OPEN | STATUS_SNOOZED | STATUS_ARCHIVED)
}

// ---------------------------------------------------- wait-reply tracker status --
pub const TRACKER_WATCHING: &str = "watching";
pub const TRACKER_RESOLVED: &str = "resolved";
pub const TRACKER_EXPIRED: &str = "expired";

pub fn is_valid_tracker_status(status: &str) -> bool {
    matches!(
        status,
        TRACKER_WATCHING | TRACKER_RESOLVED | TRACKER_EXPIRED
    )
}

// ------------------------------------------------------- delivery ledger status --
pub const DELIVERY_PENDING: &str = "pending";
pub const DELIVERY_SENT: &str = "sent";
pub const DELIVERY_FAILED: &str = "failed";

pub fn is_valid_delivery_status(status: &str) -> bool {
    matches!(status, DELIVERY_PENDING | DELIVERY_SENT | DELIVERY_FAILED)
}

// ---------------------------------------------------------------- structs --

/// One row in the unified triage lane. `user_id` is the authoritative scope;
/// it is skipped during serialization so it never leaves the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TriageItem {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub channel: String,
    pub source_id: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub snippet: String,
    pub urgency: String,
    pub status: String,
    pub due_at: Option<i64>,
    pub created_at: i64,
}

/// A bounded follow-up watch: if no correlated `In-Reply-To` arrives by
/// `due_at`, a reminder is surfaced. It never auto-sends a nudge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WaitReplyTracker {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub channel: String,
    pub source_id: String,
    #[serde(default)]
    pub message_id: String,
    pub due_at: i64,
    pub status: String,
    pub created_at: i64,
}

/// One idempotent outbound delivery. `idempotency_key` is deterministic:
/// the same user + channel + destination + content always yields the same
/// key, so a retried send can be recognised and skipped instead of duplicated.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryLedgerEntry {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub idempotency_key: String,
    pub channel: String,
    #[serde(default)]
    pub destination: String,
    pub status: String,
    pub created_at: i64,
}

// ------------------------------------------------------------ idempotency --

/// Deterministic idempotency key for an outbound delivery. The unit separator
/// (`\u{1f}`) keeps fields unambiguous even when they contain `|` or spaces.
/// Same input always produces the same key (a security invariant).
pub fn idempotency_key(user_id: &str, channel: &str, destination: &str, content: &str) -> String {
    sha256_hex(format!(
        "{user_id}\u{1f}{channel}\u{1f}{destination}\u{1f}{content}"
    ))
}

// ------------------------------------------------------------- aggregation --

/// Deterministically order the active triage lane: most urgent first, then the
/// earliest deadline, then the oldest item. Archived items are excluded (they
/// are out of the lane); snoozed items whose `due_at` is still in the future
/// are hidden until they wake. The result is a fresh sorted vector; the input
/// is not mutated.
pub fn aggregate_triage(items: &[TriageItem], now_unix: i64) -> Vec<TriageItem> {
    let mut active: Vec<TriageItem> = items
        .iter()
        .filter(|item| {
            if item.status == STATUS_ARCHIVED {
                return false;
            }
            if item.status == STATUS_SNOOZED {
                // A snoozed item stays hidden until its wake time.
                return item.due_at.map(|due| due <= now_unix).unwrap_or(false);
            }
            true
        })
        .cloned()
        .collect();
    active.sort_by(|a, b| {
        urgency_rank(&a.urgency)
            .cmp(&urgency_rank(&b.urgency))
            .then_with(|| match (a.due_at, b.due_at) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    active
}

// ------------------------------------------------------- wait-reply checks --

/// Result of checking one wait-for-reply tracker against arrived mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackerCheck {
    /// Still watching, deadline not reached.
    Watching,
    /// A correlated `In-Reply-To` arrived -> resolved.
    Resolved,
    /// Deadline passed with no reply -> reminder candidate (never auto-sent).
    ReminderDue,
}

/// Check one tracker. `arrived_message_ids` holds the `In-Reply-To` values
/// (and bare message ids) seen on inbound mail since the tracker was created.
pub fn check_wait_reply_tracker(
    tracker: &WaitReplyTracker,
    arrived_message_ids: &HashSet<String>,
    now_unix: i64,
) -> TrackerCheck {
    if tracker.status != TRACKER_WATCHING {
        return TrackerCheck::Watching;
    }
    let answered = (!tracker.message_id.is_empty()
        && arrived_message_ids.contains(&tracker.message_id))
        || arrived_message_ids.contains(&tracker.source_id);
    if answered {
        return TrackerCheck::Resolved;
    }
    if now_unix >= tracker.due_at {
        return TrackerCheck::ReminderDue;
    }
    TrackerCheck::Watching
}

/// Scan every watching tracker and return the ones that are due for a
/// reminder (deadline passed, no correlated reply). Pure and deterministic;
/// the caller decides how to surface the reminder (card / morning brief) and
/// must never auto-send.
pub fn due_wait_reply_reminders(
    trackers: &[WaitReplyTracker],
    arrived_message_ids: &HashSet<String>,
    now_unix: i64,
) -> Vec<WaitReplyTracker> {
    trackers
        .iter()
        .filter(|t| {
            check_wait_reply_tracker(t, arrived_message_ids, now_unix) == TrackerCheck::ReminderDue
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------- voice-note structuring --

/// One structured action extracted from a voice-note transcription. These are
/// STAGED as drafts (approvals / tasks), never written directly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VoiceAction {
    /// `task`, `deadline`, or `draft_reply`.
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// Optional ISO-8601 or unix deadline when one was spoken.
    pub due_at: Option<i64>,
}

pub fn is_valid_voice_action_kind(kind: &str) -> bool {
    matches!(kind, "task" | "deadline" | "draft_reply")
}

/// Deterministically extract structured actions from a voice-note
/// transcription. This is intentionally rule-based (no model call): lines
/// beginning with a trigger phrase become staged drafts.
///
/// Triggers (case-insensitive, at the start of a line):
/// - `remind me to ...` / `task: ...` -> a `task`
/// - `deadline ...` / `due ...` / `by <day>` -> a `deadline`
/// - `reply ...` / `draft reply ...` -> a `draft_reply`
///
/// Everything is returned as a [`VoiceAction`] draft; nothing is persisted or
/// sent here. Callers stage them through the normal approval/task paths.
pub fn extract_voice_actions(transcript: &str, now_unix: i64) -> Vec<VoiceAction> {
    let mut actions = Vec::new();
    for raw_line in transcript.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_lowercase();
        let (kind, rest) = if let Some(rest) = lower
            .strip_prefix("remind me to ")
            .or_else(|| lower.strip_prefix("task:"))
            .or_else(|| lower.strip_prefix("task "))
        {
            ("task", rest.trim().to_owned())
        } else if let Some(rest) = lower
            .strip_prefix("deadline:")
            .or_else(|| lower.strip_prefix("deadline "))
            .or_else(|| lower.strip_prefix("due "))
        {
            ("deadline", rest.trim().to_owned())
        } else if let Some(rest) = lower
            .strip_prefix("draft reply:")
            .or_else(|| lower.strip_prefix("draft reply "))
            .or_else(|| lower.strip_prefix("reply:"))
            .or_else(|| lower.strip_prefix("reply "))
        {
            ("draft_reply", rest.trim().to_owned())
        } else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        // Preserve the original casing of the captured text where possible.
        let detail: String = line
            .chars()
            .skip(line.len() - rest.len())
            .collect::<String>()
            .trim()
            .to_owned();
        let detail = if detail.is_empty() {
            rest.clone()
        } else {
            detail
        };
        actions.push(VoiceAction {
            kind: kind.to_owned(),
            title: detail.chars().take(120).collect(),
            detail: detail.chars().take(500).collect(),
            // Rule-based extraction cannot know a real date; a deadline kind
            // without an explicit date is staged with no due_at for the member
            // to confirm. `now_unix` is accepted for callers that later add
            // date parsing; kept for a stable signature.
            due_at: None,
        });
        let _ = now_unix;
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        id: &str,
        urgency: &str,
        status: &str,
        due_at: Option<i64>,
        created_at: i64,
    ) -> TriageItem {
        TriageItem {
            id: id.to_owned(),
            user_id: "u1".to_owned(),
            channel: CHANNEL_MAIL.to_owned(),
            source_id: format!("src-{id}"),
            subject: format!("Subject {id}"),
            snippet: String::new(),
            urgency: urgency.to_owned(),
            status: status.to_owned(),
            due_at,
            created_at,
        }
    }

    #[test]
    fn idempotency_key_is_deterministic_and_scoped() {
        let a = idempotency_key("u1", "mail", "bob@example.org", "hello");
        let b = idempotency_key("u1", "mail", "bob@example.org", "hello");
        assert_eq!(a, b, "same input must give the same key");
        // Different user -> different key (UID isolation).
        let c = idempotency_key("u2", "mail", "bob@example.org", "hello");
        assert_ne!(a, c);
        // Different content -> different key.
        let d = idempotency_key("u1", "mail", "bob@example.org", "hello!");
        assert_ne!(a, d);
        // Different channel -> different key.
        let e = idempotency_key("u1", "whatsapp", "bob@example.org", "hello");
        assert_ne!(a, e);
        // Field separator is unambiguous even with | in content.
        let f = idempotency_key("u1", "mail", "a|b", "c");
        let g = idempotency_key("u1", "mail", "a", "b|c");
        assert_ne!(f, g);
    }

    #[test]
    fn aggregate_sorts_by_urgency_then_deadline_and_hides_archived() {
        let items = vec![
            item("standard", URGENCY_STANDARD, STATUS_OPEN, None, 1),
            item("critical", URGENCY_CRITICAL, STATUS_OPEN, Some(500), 2),
            item("elevated", URGENCY_ELEVATED, STATUS_OPEN, Some(100), 3),
            item(
                "archived-critical",
                URGENCY_CRITICAL,
                STATUS_ARCHIVED,
                Some(1),
                4,
            ),
            item(
                "critical-earlier",
                URGENCY_CRITICAL,
                STATUS_OPEN,
                Some(50),
                5,
            ),
        ];
        let lane = aggregate_triage(&items, 1_000);
        let ids: Vec<&str> = lane.iter().map(|i| i.id.as_str()).collect();
        // Archived excluded; critical before elevated before standard;
        // among criticals the earlier due_at wins.
        assert_eq!(
            ids,
            vec!["critical-earlier", "critical", "elevated", "standard"]
        );
    }

    #[test]
    fn aggregate_hides_snoozed_until_wake() {
        let items = vec![
            item(
                "snoozed-future",
                URGENCY_CRITICAL,
                STATUS_SNOOZED,
                Some(2_000),
                1,
            ),
            item(
                "snoozed-due",
                URGENCY_STANDARD,
                STATUS_SNOOZED,
                Some(500),
                2,
            ),
            item("open", URGENCY_STANDARD, STATUS_OPEN, None, 3),
        ];
        let lane = aggregate_triage(&items, 1_000);
        let ids: Vec<&str> = lane.iter().map(|i| i.id.as_str()).collect();
        // snoozed-future (wake 2000 > now 1000) hidden; snoozed-due awake.
        assert_eq!(ids, vec!["snoozed-due", "open"]);
    }

    #[test]
    fn wait_reply_tracker_lifecycle() {
        let tracker = WaitReplyTracker {
            id: "t1".to_owned(),
            user_id: "u1".to_owned(),
            channel: CHANNEL_MAIL.to_owned(),
            source_id: "msg-1".to_owned(),
            message_id: "<m1@example.org>".to_owned(),
            due_at: 1_000,
            status: TRACKER_WATCHING.to_owned(),
            created_at: 1,
        };
        let no_arrivals = HashSet::new();
        // Before the deadline, no reply -> still watching.
        assert_eq!(
            check_wait_reply_tracker(&tracker, &no_arrivals, 500),
            TrackerCheck::Watching
        );
        // At the deadline with no reply -> reminder due.
        assert_eq!(
            check_wait_reply_tracker(&tracker, &no_arrivals, 1_000),
            TrackerCheck::ReminderDue
        );
        // A correlated In-Reply-To arrived -> resolved, even past the deadline.
        let mut arrivals = HashSet::new();
        arrivals.insert("<m1@example.org>".to_owned());
        assert_eq!(
            check_wait_reply_tracker(&tracker, &arrivals, 2_000),
            TrackerCheck::Resolved
        );
        // due_wait_reply_reminders only surfaces the due+unanswered ones.
        let reminders =
            due_wait_reply_reminders(std::slice::from_ref(&tracker), &no_arrivals, 2_000);
        assert_eq!(reminders.len(), 1);
        let reminders = due_wait_reply_reminders(&[tracker], &arrivals, 2_000);
        assert!(reminders.is_empty());
    }

    #[test]
    fn voice_actions_are_staged_not_sent() {
        let transcript = "Remind me to call the dentist\nDeadline: submit tax form\nDraft reply: thanks, see you Monday\njust a plain line";
        let actions = extract_voice_actions(transcript, 0);
        assert_eq!(actions.len(), 3);
        assert_eq!(actions[0].kind, "task");
        assert_eq!(actions[1].kind, "deadline");
        assert_eq!(actions[2].kind, "draft_reply");
        assert!(actions.iter().all(|a| a.due_at.is_none()));
        assert!(extract_voice_actions("nothing actionable here", 0).is_empty());
    }
}
