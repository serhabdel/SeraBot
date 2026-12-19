//! Triage lane, wait-reply trackers and the idempotent delivery ledger
//! persistence (Pillar 3, 0.75.4).
//!
//! Like the rest of the store, every method that touches a user's rows takes
//! the acting `user_id` first and filters on it. There is no unscoped path to
//! another user's triage items, trackers or delivery entries.

use rusqlite::params;

use crate::domain::new_id;
use crate::error::{Result, SeraError};
use crate::store::Store;
use crate::triage::{
    DeliveryLedgerEntry, TriageItem, WaitReplyTracker, is_valid_channel, is_valid_delivery_status,
    is_valid_tracker_status, is_valid_triage_status, is_valid_urgency,
};

const TRIAGE_COLUMNS: &str =
    "id, user_id, channel, source_id, subject, snippet, urgency, status, due_at, created_at";
const TRACKER_COLUMNS: &str =
    "id, user_id, channel, source_id, message_id, due_at, status, created_at";
const DELIVERY_COLUMNS: &str =
    "id, user_id, idempotency_key, channel, destination, status, created_at";

fn triage_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TriageItem> {
    Ok(TriageItem {
        id: row.get(0)?,
        user_id: row.get(1)?,
        channel: row.get(2)?,
        source_id: row.get(3)?,
        subject: row.get(4)?,
        snippet: row.get(5)?,
        urgency: row.get(6)?,
        status: row.get(7)?,
        due_at: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn tracker_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WaitReplyTracker> {
    Ok(WaitReplyTracker {
        id: row.get(0)?,
        user_id: row.get(1)?,
        channel: row.get(2)?,
        source_id: row.get(3)?,
        message_id: row.get(4)?,
        due_at: row.get(5)?,
        status: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn delivery_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryLedgerEntry> {
    Ok(DeliveryLedgerEntry {
        id: row.get(0)?,
        user_id: row.get(1)?,
        idempotency_key: row.get(2)?,
        channel: row.get(3)?,
        destination: row.get(4)?,
        status: row.get(5)?,
        created_at: row.get(6)?,
    })
}

/// Input for staging one triage item.
#[derive(Debug, Clone)]
pub struct TriageItemInput {
    pub channel: String,
    pub source_id: String,
    pub subject: String,
    pub snippet: String,
    pub urgency: String,
    pub due_at: Option<i64>,
}

impl Store {
    // --------------------------------------------------------- triage items --

    /// Stage one triage item for the acting user. Validates channel/urgency.
    pub fn create_triage_item(&self, user_id: &str, input: &TriageItemInput) -> Result<TriageItem> {
        if !is_valid_channel(&input.channel) {
            return Err(SeraError::Validation(format!(
                "invalid triage channel '{}'",
                input.channel
            )));
        }
        if !is_valid_urgency(&input.urgency) {
            return Err(SeraError::Validation(format!(
                "invalid triage urgency '{}'",
                input.urgency
            )));
        }
        let id = new_id();
        let now = chrono::Utc::now().timestamp();
        let subject: String = input.subject.chars().take(300).collect();
        let snippet: String = input.snippet.chars().take(500).collect();
        let source_id: String = input.source_id.chars().take(300).collect();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO triage_items (id, user_id, channel, source_id, subject, snippet,
                                       urgency, status, due_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'open', ?8, ?9)",
            params![
                id,
                user_id,
                input.channel,
                source_id,
                subject,
                snippet,
                input.urgency,
                input.due_at,
                now
            ],
        )?;
        Ok(TriageItem {
            id,
            user_id: user_id.to_owned(),
            channel: input.channel.clone(),
            source_id,
            subject,
            snippet,
            urgency: input.urgency.clone(),
            status: crate::triage::STATUS_OPEN.to_owned(),
            due_at: input.due_at,
            created_at: now,
        })
    }

    /// List one user's triage items, optionally filtered by status. Most
    /// urgent first (the SQL pre-sort; `triage::aggregate_triage` re-sorts the
    /// active lane deterministically for the API).
    pub fn list_triage_items(
        &self,
        user_id: &str,
        status: Option<&str>,
    ) -> Result<Vec<TriageItem>> {
        let connection = self.connection()?;
        let mut out = Vec::new();
        match status {
            Some(status) => {
                let mut stmt = connection.prepare(&format!(
                    "SELECT {TRIAGE_COLUMNS} FROM triage_items
                     WHERE user_id = ?1 AND status = ?2
                     ORDER BY created_at DESC"
                ))?;
                for row in stmt.query_map(params![user_id, status], triage_from_row)? {
                    out.push(row?);
                }
            }
            None => {
                let mut stmt = connection.prepare(&format!(
                    "SELECT {TRIAGE_COLUMNS} FROM triage_items
                     WHERE user_id = ?1
                     ORDER BY created_at DESC"
                ))?;
                for row in stmt.query_map(params![user_id], triage_from_row)? {
                    out.push(row?);
                }
            }
        }
        Ok(out)
    }

    /// Get one triage item, scoped to the acting user.
    pub fn get_triage_item(&self, user_id: &str, id: &str) -> Result<Option<TriageItem>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {TRIAGE_COLUMNS} FROM triage_items
             WHERE user_id = ?1 AND id = ?2"
        ))?;
        let mut rows = stmt.query_map(params![user_id, id], triage_from_row)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Set a triage item's status (open/snoozed/archived), scoped to the user.
    /// Returns the updated item, or `None` when the id is not the user's.
    pub fn set_triage_item_status(
        &self,
        user_id: &str,
        id: &str,
        status: &str,
        due_at: Option<i64>,
    ) -> Result<Option<TriageItem>> {
        if !is_valid_triage_status(status) {
            return Err(SeraError::Validation(format!(
                "invalid triage status '{status}'"
            )));
        }
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE triage_items SET status = ?3, due_at = ?4
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, status, due_at],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        drop(connection);
        self.get_triage_item(user_id, id)
    }

    /// Snooze a triage item until `wake_at` (unix seconds).
    pub fn snooze_triage_item(
        &self,
        user_id: &str,
        id: &str,
        wake_at: i64,
    ) -> Result<Option<TriageItem>> {
        self.set_triage_item_status(user_id, id, crate::triage::STATUS_SNOOZED, Some(wake_at))
    }

    /// Archive a triage item (removes it from the active lane).
    pub fn archive_triage_item(&self, user_id: &str, id: &str) -> Result<Option<TriageItem>> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE triage_items SET status = ?3
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, crate::triage::STATUS_ARCHIVED],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        drop(connection);
        self.get_triage_item(user_id, id)
    }

    // ---------------------------------------------------- wait-reply trackers --

    /// Start watching a sent message for a correlated reply by `due_at`.
    pub fn create_wait_reply_tracker(
        &self,
        user_id: &str,
        channel: &str,
        source_id: &str,
        message_id: &str,
        due_at: i64,
    ) -> Result<WaitReplyTracker> {
        if !is_valid_channel(channel) {
            return Err(SeraError::Validation(format!(
                "invalid tracker channel '{channel}'"
            )));
        }
        let id = new_id();
        let now = chrono::Utc::now().timestamp();
        let source_id: String = source_id.chars().take(300).collect();
        let message_id: String = message_id.chars().take(300).collect();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO wait_reply_trackers (id, user_id, channel, source_id, message_id,
                                              due_at, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'watching', ?7)",
            params![id, user_id, channel, source_id, message_id, due_at, now],
        )?;
        Ok(WaitReplyTracker {
            id,
            user_id: user_id.to_owned(),
            channel: channel.to_owned(),
            source_id,
            message_id,
            due_at,
            status: crate::triage::TRACKER_WATCHING.to_owned(),
            created_at: now,
        })
    }

    /// List one user's trackers, optionally filtered by status.
    pub fn list_wait_reply_trackers(
        &self,
        user_id: &str,
        status: Option<&str>,
    ) -> Result<Vec<WaitReplyTracker>> {
        let connection = self.connection()?;
        let mut out = Vec::new();
        match status {
            Some(status) => {
                let mut stmt = connection.prepare(&format!(
                    "SELECT {TRACKER_COLUMNS} FROM wait_reply_trackers
                     WHERE user_id = ?1 AND status = ?2
                     ORDER BY due_at ASC"
                ))?;
                for row in stmt.query_map(params![user_id, status], tracker_from_row)? {
                    out.push(row?);
                }
            }
            None => {
                let mut stmt = connection.prepare(&format!(
                    "SELECT {TRACKER_COLUMNS} FROM wait_reply_trackers
                     WHERE user_id = ?1
                     ORDER BY due_at ASC"
                ))?;
                for row in stmt.query_map(params![user_id], tracker_from_row)? {
                    out.push(row?);
                }
            }
        }
        Ok(out)
    }

    /// List one user's watching trackers whose deadline has passed (reminder
    /// candidates). The caller surfaces a reminder; nothing is auto-sent.
    pub fn list_due_wait_reply_trackers(
        &self,
        user_id: &str,
        now_unix: i64,
    ) -> Result<Vec<WaitReplyTracker>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {TRACKER_COLUMNS} FROM wait_reply_trackers
             WHERE user_id = ?1 AND status = 'watching' AND due_at <= ?2
             ORDER BY due_at ASC"
        ))?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![user_id, now_unix], tracker_from_row)? {
            out.push(row?);
        }
        Ok(out)
    }

    /// Set a tracker's status (watching/resolved/expired), scoped to the user.
    pub fn set_wait_reply_tracker_status(
        &self,
        user_id: &str,
        id: &str,
        status: &str,
    ) -> Result<Option<WaitReplyTracker>> {
        if !is_valid_tracker_status(status) {
            return Err(SeraError::Validation(format!(
                "invalid tracker status '{status}'"
            )));
        }
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE wait_reply_trackers SET status = ?3
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, status],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let mut stmt = connection.prepare(&format!(
            "SELECT {TRACKER_COLUMNS} FROM wait_reply_trackers
             WHERE user_id = ?1 AND id = ?2"
        ))?;
        let mut rows = stmt.query_map(params![user_id, id], tracker_from_row)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    // ------------------------------------------------------ delivery ledger --

    /// Look up a delivery by its deterministic idempotency key, scoped to the
    /// user. Returns `Some(entry)` when this exact send was already recorded.
    pub fn check_idempotency(
        &self,
        user_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<DeliveryLedgerEntry>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {DELIVERY_COLUMNS} FROM delivery_ledger
             WHERE user_id = ?1 AND idempotency_key = ?2"
        ))?;
        let mut rows = stmt.query_map(params![user_id, idempotency_key], delivery_from_row)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Record a delivery attempt. The `(user_id, idempotency_key)` pair is
    /// UNIQUE: recording the same key twice returns the existing entry rather
    /// than duplicating it, so a retried send can never double-record.
    pub fn record_delivery(
        &self,
        user_id: &str,
        idempotency_key: &str,
        channel: &str,
        destination: &str,
        status: &str,
    ) -> Result<DeliveryLedgerEntry> {
        if !is_valid_channel(channel) {
            return Err(SeraError::Validation(format!(
                "invalid delivery channel '{channel}'"
            )));
        }
        if !is_valid_delivery_status(status) {
            return Err(SeraError::Validation(format!(
                "invalid delivery status '{status}'"
            )));
        }
        // Already recorded? Return the existing row (idempotent on retry).
        if let Some(existing) = self.check_idempotency(user_id, idempotency_key)? {
            return Ok(existing);
        }
        let id = new_id();
        let now = chrono::Utc::now().timestamp();
        let destination: String = destination.chars().take(300).collect();
        let connection = self.connection()?;
        connection.execute(
            "INSERT OR IGNORE INTO delivery_ledger
                 (id, user_id, idempotency_key, channel, destination, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                user_id,
                idempotency_key,
                channel,
                destination,
                status,
                now
            ],
        )?;
        drop(connection);
        // Read back whichever row now holds the key (ours or a concurrent one).
        match self.check_idempotency(user_id, idempotency_key)? {
            Some(entry) => Ok(entry),
            None => Err(SeraError::Internal(
                "delivery ledger record vanished after insert".into(),
            )),
        }
    }

    /// Mark an existing delivery entry's status (e.g. pending -> sent/failed).
    pub fn set_delivery_status(
        &self,
        user_id: &str,
        idempotency_key: &str,
        status: &str,
    ) -> Result<()> {
        if !is_valid_delivery_status(status) {
            return Err(SeraError::Validation(format!(
                "invalid delivery status '{status}'"
            )));
        }
        let connection = self.connection()?;
        connection.execute(
            "UPDATE delivery_ledger SET status = ?3
             WHERE user_id = ?1 AND idempotency_key = ?2",
            params![user_id, idempotency_key, status],
        )?;
        Ok(())
    }

    /// List the user's most recent delivery ledger entries.
    pub fn list_recent_deliveries(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<DeliveryLedgerEntry>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {DELIVERY_COLUMNS} FROM delivery_ledger
             WHERE user_id = ?1
             ORDER BY created_at DESC
             LIMIT ?2"
        ))?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![user_id, limit as i64], delivery_from_row)? {
            out.push(row?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triage::{
        CHANNEL_MAIL, CHANNEL_WHATSAPP, DELIVERY_SENT, STATUS_ARCHIVED, STATUS_SNOOZED,
        TRACKER_RESOLVED, TRACKER_WATCHING, URGENCY_CRITICAL, URGENCY_STANDARD,
    };

    fn store() -> Store {
        Store::open_in_memory(384).unwrap()
    }

    fn member(store: &Store, subject: &str) -> String {
        store
            .create_user(
                &format!("microsoft:{subject}"),
                &format!("{subject}@example.example"),
                subject,
            )
            .unwrap()
            .id
    }

    #[test]
    fn triage_items_are_uid_scoped() {
        let store = store();
        let alice = member(&store, "triage-alice");
        let bob = member(&store, "triage-bob");

        let item = store
            .create_triage_item(
                &alice,
                &TriageItemInput {
                    channel: CHANNEL_MAIL.to_owned(),
                    source_id: "msg-1".to_owned(),
                    subject: "Hello".to_owned(),
                    snippet: "snip".to_owned(),
                    urgency: URGENCY_CRITICAL.to_owned(),
                    due_at: None,
                },
            )
            .unwrap();

        // Alice sees it; Bob does not.
        assert_eq!(store.list_triage_items(&alice, None).unwrap().len(), 1);
        assert!(store.list_triage_items(&bob, None).unwrap().is_empty());
        assert!(store.get_triage_item(&bob, &item.id).unwrap().is_none());
        assert!(store.get_triage_item(&alice, &item.id).unwrap().is_some());

        // Bob cannot snooze or archive Alice's item.
        assert!(
            store
                .snooze_triage_item(&bob, &item.id, 999)
                .unwrap()
                .is_none()
        );
        assert!(store.archive_triage_item(&bob, &item.id).unwrap().is_none());
        // Status unchanged for Alice.
        assert_eq!(
            store
                .get_triage_item(&alice, &item.id)
                .unwrap()
                .unwrap()
                .status,
            crate::triage::STATUS_OPEN
        );
    }

    #[test]
    fn snooze_and_archive_update_status() {
        let store = store();
        let alice = member(&store, "triage-snooze");
        let item = store
            .create_triage_item(
                &alice,
                &TriageItemInput {
                    channel: CHANNEL_WHATSAPP.to_owned(),
                    source_id: "chat-1".to_owned(),
                    subject: "Wa".to_owned(),
                    snippet: String::new(),
                    urgency: URGENCY_STANDARD.to_owned(),
                    due_at: None,
                },
            )
            .unwrap();

        let snoozed = store
            .snooze_triage_item(&alice, &item.id, 1_500)
            .unwrap()
            .unwrap();
        assert_eq!(snoozed.status, STATUS_SNOOZED);
        assert_eq!(snoozed.due_at, Some(1_500));

        let archived = store
            .archive_triage_item(&alice, &item.id)
            .unwrap()
            .unwrap();
        assert_eq!(archived.status, STATUS_ARCHIVED);

        // Archived items are excluded from the active lane.
        let all = store.list_triage_items(&alice, None).unwrap();
        let lane = crate::triage::aggregate_triage(&all, 2_000);
        assert!(lane.is_empty());
    }

    #[test]
    fn wait_reply_tracker_lifecycle_store() {
        let store = store();
        let alice = member(&store, "triage-tracker");
        let bob = member(&store, "triage-tracker-bob");

        let tracker = store
            .create_wait_reply_tracker(&alice, CHANNEL_MAIL, "msg-9", "<m9@example.org>", 1_000)
            .unwrap();
        assert_eq!(tracker.status, TRACKER_WATCHING);

        // Due listing is UID-scoped.
        assert_eq!(
            store
                .list_due_wait_reply_trackers(&alice, 2_000)
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .list_due_wait_reply_trackers(&bob, 2_000)
                .unwrap()
                .is_empty()
        );
        // Not yet due.
        assert!(
            store
                .list_due_wait_reply_trackers(&alice, 500)
                .unwrap()
                .is_empty()
        );

        // Bob cannot resolve Alice's tracker.
        assert!(
            store
                .set_wait_reply_tracker_status(&bob, &tracker.id, TRACKER_RESOLVED)
                .unwrap()
                .is_none()
        );
        // Alice resolves it.
        let resolved = store
            .set_wait_reply_tracker_status(&alice, &tracker.id, TRACKER_RESOLVED)
            .unwrap()
            .unwrap();
        assert_eq!(resolved.status, TRACKER_RESOLVED);
        // No longer due once resolved.
        assert!(
            store
                .list_due_wait_reply_trackers(&alice, 2_000)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn delivery_ledger_dedups_same_key() {
        let store = store();
        let alice = member(&store, "triage-deliv");
        let bob = member(&store, "triage-deliv-bob");

        let key = crate::triage::idempotency_key(&alice, CHANNEL_MAIL, "bob@example.org", "hi");

        // First record.
        let first = store
            .record_delivery(&alice, &key, CHANNEL_MAIL, "bob@example.org", DELIVERY_SENT)
            .unwrap();
        assert_eq!(first.status, DELIVERY_SENT);

        // Same key again -> same entry, no duplicate.
        let second = store
            .record_delivery(&alice, &key, CHANNEL_MAIL, "bob@example.org", DELIVERY_SENT)
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(store.list_recent_deliveries(&alice, 10).unwrap().len(), 1);

        // check_idempotency finds it for Alice but not for Bob (UID scope).
        assert!(store.check_idempotency(&alice, &key).unwrap().is_some());
        assert!(store.check_idempotency(&bob, &key).unwrap().is_none());

        // A different key records a second entry.
        let key2 = crate::triage::idempotency_key(&alice, CHANNEL_MAIL, "bob@example.org", "hi2");
        store
            .record_delivery(
                &alice,
                &key2,
                CHANNEL_MAIL,
                "bob@example.org",
                DELIVERY_SENT,
            )
            .unwrap();
        assert_eq!(store.list_recent_deliveries(&alice, 10).unwrap().len(), 2);
    }
}
