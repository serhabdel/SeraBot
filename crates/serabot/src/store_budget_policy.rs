//! Budget policy & route ROI persistence (0.75.4, pillar 4).
//!
//! Like the rest of the store, every method that touches a user's rows takes
//! the acting `user_id` first and filters on it. `route_roi_metrics` holds one
//! daily aggregate row per (user, bot, routine): tokens, failovers and cost
//! accumulate, and the latency percentiles are recomputed on every sample
//! from the bounded per-call sample list kept on the row.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

use crate::budget_policy::{BudgetMode, BudgetPolicy, BudgetPolicyInput, FallbackRoute};
use crate::domain::new_id;
use crate::error::Result;
use crate::store::Store;

/// Most per-call latency samples kept on one daily row. A day with more
/// calls than this still records every token and cost; the latency
/// percentiles then cover the first `MAX_LATENCY_SAMPLES` calls of the day.
const MAX_LATENCY_SAMPLES: usize = 2_000;

/// One model call's contribution to the route ROI metrics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteRoiSample {
    pub user_id: String,
    pub bot_name: String,
    /// Empty for interactive turns; the routine name for scheduled runs.
    pub routine_name: String,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub total_tokens: i64,
    pub latency_ms: i64,
    pub cost_cents: i64,
}

/// One daily aggregate row, as read back for reporting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RouteRoiRow {
    pub id: String,
    pub bot_name: String,
    pub routine_name: String,
    pub date: String,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub total_tokens: i64,
    pub latency_p50_ms: i64,
    pub latency_p95_ms: i64,
    pub failover_count: i64,
    pub cost_cents: i64,
    /// The raw per-call latency samples behind the percentiles.
    #[serde(skip)]
    pub latency_samples: Vec<i64>,
}

impl Store {
    // ------------------------------------------------------- budget policy --

    /// The acting user's budget policy, if they have saved one.
    pub fn get_budget_policy(&self, user_id: &str) -> Result<Option<BudgetPolicy>> {
        let connection = self.connection()?;
        let row = connection
            .query_row(
                "SELECT mode, monthly_budget_cents, fallback_route_json, updated_at
                 FROM budget_policies WHERE user_id = ?1",
                params![user_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((mode, monthly_budget_cents, fallback_route_json, updated_at)) = row else {
            return Ok(None);
        };
        let fallback_route = fallback_route_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<FallbackRoute>(raw).ok());
        Ok(Some(BudgetPolicy {
            user_id: user_id.to_owned(),
            mode: BudgetMode::parse(&mode).unwrap_or_default(),
            monthly_budget_cents,
            fallback_route,
            updated_at,
        }))
    }

    /// Save (or replace) the acting user's budget policy. Validated by the
    /// caller-facing input type; the audit event is recorded by the API layer.
    pub fn set_budget_policy(
        &self,
        user_id: &str,
        input: &BudgetPolicyInput,
    ) -> Result<BudgetPolicy> {
        input.validate()?;
        let connection = self.connection()?;
        let now = chrono::Utc::now().to_rfc3339();
        let fallback_route_json = input
            .fallback_route
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        connection.execute(
            "INSERT INTO budget_policies(user_id, mode, monthly_budget_cents, fallback_route_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id) DO UPDATE SET mode = excluded.mode,
                monthly_budget_cents = excluded.monthly_budget_cents,
                fallback_route_json = excluded.fallback_route_json,
                updated_at = excluded.updated_at",
            params![
                user_id,
                input.mode.as_str(),
                input.monthly_budget_cents,
                fallback_route_json,
                now
            ],
        )?;
        Ok(BudgetPolicy {
            user_id: user_id.to_owned(),
            mode: input.mode,
            monthly_budget_cents: input.monthly_budget_cents,
            fallback_route: input.fallback_route.clone(),
            updated_at: now,
        })
    }

    // ------------------------------------------------------ route ROI rows --

    /// Record one model call's tokens, latency sample and estimated cost
    /// against today's aggregate row for (user, bot, routine). Never fails a
    /// turn: callers treat errors as observability gaps.
    pub fn record_route_roi_sample(&self, sample: &RouteRoiSample) -> Result<()> {
        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(String, i64, i64, i64, i64, String)> = tx
            .query_row(
                "SELECT id, cache_read_tokens, cache_write_tokens, total_tokens,
                        cost_cents, latency_samples_json
                 FROM route_roi_metrics
                 WHERE user_id = ?1 AND bot_name = ?2 AND routine_name = ?3 AND date = ?4",
                params![sample.user_id, sample.bot_name, sample.routine_name, date],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        match existing {
            Some((id, cache_read, cache_write, total, cost, samples_json)) => {
                let mut samples: Vec<i64> = serde_json::from_str(&samples_json).unwrap_or_default();
                if samples.len() < MAX_LATENCY_SAMPLES {
                    samples.push(sample.latency_ms.max(0));
                }
                let mut sorted = samples.clone();
                sorted.sort_unstable();
                let p50 = crate::usage_insights::percentile(&sorted, 50);
                let p95 = crate::usage_insights::percentile(&sorted, 95);
                tx.execute(
                    "UPDATE route_roi_metrics SET cache_read_tokens = ?2,
                        cache_write_tokens = ?3, total_tokens = ?4,
                        latency_p50_ms = ?5, latency_p95_ms = ?6,
                        cost_cents = ?7, latency_samples_json = ?8
                     WHERE id = ?1",
                    params![
                        id,
                        cache_read + sample.cache_read_tokens,
                        cache_write + sample.cache_write_tokens,
                        total + sample.total_tokens,
                        p50,
                        p95,
                        cost + sample.cost_cents,
                        serde_json::to_string(&samples)?,
                    ],
                )?;
            }
            None => {
                let samples = vec![sample.latency_ms.max(0)];
                tx.execute(
                    "INSERT INTO route_roi_metrics(id, user_id, bot_name, routine_name, date,
                        cache_read_tokens, cache_write_tokens, total_tokens,
                        latency_p50_ms, latency_p95_ms, failover_count, cost_cents,
                        latency_samples_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?12)",
                    params![
                        new_id(),
                        sample.user_id,
                        sample.bot_name,
                        sample.routine_name,
                        date,
                        sample.cache_read_tokens,
                        sample.cache_write_tokens,
                        sample.total_tokens,
                        sample.latency_ms.max(0),
                        sample.latency_ms.max(0),
                        sample.cost_cents,
                        serde_json::to_string(&samples)?,
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Add one failover to today's aggregate row for (user, bot, routine),
    /// creating the row when the first event of the day is a failover.
    pub fn record_route_roi_failover(
        &self,
        user_id: &str,
        bot_name: &str,
        routine_name: &str,
    ) -> Result<()> {
        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE route_roi_metrics SET failover_count = failover_count + 1
             WHERE user_id = ?1 AND bot_name = ?2 AND routine_name = ?3 AND date = ?4",
            params![user_id, bot_name, routine_name, date],
        )?;
        if changed == 0 {
            connection.execute(
                "INSERT INTO route_roi_metrics(id, user_id, bot_name, routine_name, date,
                    failover_count, latency_samples_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, '[]')
                 ON CONFLICT(user_id, bot_name, routine_name, date) DO NOTHING",
                params![new_id(), user_id, bot_name, routine_name, date],
            )?;
        }
        Ok(())
    }

    /// The acting user's aggregate rows at or after `since` (RFC 3339).
    pub fn route_roi_rows(&self, user_id: &str, since: &str) -> Result<Vec<RouteRoiRow>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, bot_name, routine_name, date, cache_read_tokens, cache_write_tokens,
                    total_tokens, latency_p50_ms, latency_p95_ms, failover_count, cost_cents,
                    latency_samples_json
             FROM route_roi_metrics
             WHERE user_id = ?1 AND date >= substr(?2, 1, 10)
             ORDER BY date ASC",
        )?;
        let rows = statement.query_map(params![user_id, since], |row| {
            let samples_json: String = row.get(11)?;
            Ok(RouteRoiRow {
                id: row.get(0)?,
                bot_name: row.get(1)?,
                routine_name: row.get(2)?,
                date: row.get(3)?,
                cache_read_tokens: row.get(4)?,
                cache_write_tokens: row.get(5)?,
                total_tokens: row.get(6)?,
                latency_p50_ms: row.get(7)?,
                latency_p95_ms: row.get(8)?,
                failover_count: row.get(9)?,
                cost_cents: row.get(10)?,
                latency_samples: serde_json::from_str(&samples_json).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Tools with at least one completed call for `bot` since `since`
    /// (RFC 3339), from the gateway's `tool.completed` audit rows.
    pub fn completed_tools_for_bot(
        &self,
        user_id: &str,
        bot: &str,
        since: &str,
    ) -> Result<BTreeSet<String>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT DISTINCT tool FROM audit_log
             WHERE event = 'tool.completed' AND actor = ?1 AND tool IS NOT NULL
               AND COALESCE(json_extract(details_json, '$.bot'), '') = ?2
               AND at >= ?3",
        )?;
        let rows =
            statement.query_map(params![user_id, bot, since], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<BTreeSet<_>>>()?)
    }

    /// The routine name on a task's turn payload, when the task came from a
    /// scheduled routine (0.75.4 ROI attribution). UID-scoped.
    pub fn routine_name_for_task(&self, user_id: &str, task_id: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT json_extract(payload_json, '$.routine_name')
                 FROM tasks WHERE id = ?1 AND user_id = ?2",
                params![task_id, user_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(
        user_id: &str,
        bot: &str,
        routine: &str,
        latency_ms: i64,
        cost_cents: i64,
    ) -> RouteRoiSample {
        RouteRoiSample {
            user_id: user_id.to_owned(),
            bot_name: bot.to_owned(),
            routine_name: routine.to_owned(),
            cache_read_tokens: 100,
            cache_write_tokens: 0,
            total_tokens: 1_000,
            latency_ms,
            cost_cents,
        }
    }

    #[test]
    fn budget_policy_crud_is_uid_scoped() {
        let store = Store::open_in_memory(8).unwrap();
        let alice = store
            .create_user("bp-alice", "a@example.example", "A")
            .unwrap()
            .id;
        let bob = store
            .create_user("bp-bob", "b@example.example", "B")
            .unwrap()
            .id;

        assert!(store.get_budget_policy(&alice).unwrap().is_none());
        let saved = store
            .set_budget_policy(
                &alice,
                &BudgetPolicyInput {
                    mode: BudgetMode::DowngradeRoutines,
                    monthly_budget_cents: 2_500,
                    fallback_route: Some(FallbackRoute {
                        provider: "cheap".into(),
                        model: "small".into(),
                        account: None,
                    }),
                },
            )
            .unwrap();
        assert_eq!(saved.mode, BudgetMode::DowngradeRoutines);
        assert_eq!(saved.monthly_budget_cents, 2_500);

        let loaded = store.get_budget_policy(&alice).unwrap().unwrap();
        assert_eq!(loaded.mode, BudgetMode::DowngradeRoutines);
        assert_eq!(
            loaded.fallback_route.as_ref().map(|r| r.provider.as_str()),
            Some("cheap")
        );
        // Bob cannot see or overwrite Alice's policy.
        assert!(store.get_budget_policy(&bob).unwrap().is_none());
        store
            .set_budget_policy(
                &bob,
                &BudgetPolicyInput {
                    mode: BudgetMode::PauseRoutines,
                    monthly_budget_cents: 100,
                    fallback_route: None,
                },
            )
            .unwrap();
        assert_eq!(
            store
                .get_budget_policy(&alice)
                .unwrap()
                .unwrap()
                .monthly_budget_cents,
            2_500
        );
        // Invalid input is rejected and changes nothing.
        assert!(
            store
                .set_budget_policy(
                    &alice,
                    &BudgetPolicyInput {
                        mode: BudgetMode::DowngradeRoutines,
                        monthly_budget_cents: 100,
                        fallback_route: None,
                    },
                )
                .is_err()
        );
        assert_eq!(
            store
                .get_budget_policy(&alice)
                .unwrap()
                .unwrap()
                .monthly_budget_cents,
            2_500
        );
    }

    #[test]
    fn roi_samples_aggregate_per_day_and_isolate_users() {
        let store = Store::open_in_memory(8).unwrap();
        let alice = store
            .create_user("roi-alice", "a@example.example", "A")
            .unwrap()
            .id;
        let bob = store
            .create_user("roi-bob", "b@example.example", "B")
            .unwrap()
            .id;

        for latency in [100, 200, 300, 400] {
            store
                .record_route_roi_sample(&sample(&alice, "main", "", latency, 5))
                .unwrap();
        }
        store
            .record_route_roi_sample(&sample(&alice, "main", "morning_brief", 150, 7))
            .unwrap();
        store
            .record_route_roi_failover(&alice, "main", "morning_brief")
            .unwrap();
        store
            .record_route_roi_failover(&alice, "main", "morning_brief")
            .unwrap();
        // Bob's rows stay separate.
        store
            .record_route_roi_sample(&sample(&bob, "main", "", 999, 1))
            .unwrap();

        let since = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
        let alice_rows = store.route_roi_rows(&alice, &since).unwrap();
        assert_eq!(alice_rows.len(), 2);
        let interactive = alice_rows
            .iter()
            .find(|row| row.routine_name.is_empty())
            .unwrap();
        assert_eq!(interactive.total_tokens, 4_000);
        assert_eq!(interactive.cache_read_tokens, 400);
        assert_eq!(interactive.cost_cents, 20);
        assert_eq!(interactive.latency_samples, vec![100, 200, 300, 400]);
        assert_eq!(interactive.latency_p50_ms, 200);
        assert_eq!(interactive.latency_p95_ms, 400);
        let routine = alice_rows
            .iter()
            .find(|row| row.routine_name == "morning_brief")
            .unwrap();
        assert_eq!(routine.failover_count, 2);
        assert_eq!(routine.cost_cents, 7);

        let bob_rows = store.route_roi_rows(&bob, &since).unwrap();
        assert_eq!(bob_rows.len(), 1);
        assert_eq!(bob_rows[0].total_tokens, 1_000);
    }

    #[test]
    fn completed_tools_are_scoped_per_user_and_bot() {
        let store = Store::open_in_memory(8).unwrap();
        let alice = store
            .create_user("tools-alice", "a@example.example", "A")
            .unwrap()
            .id;
        let bob = store
            .create_user("tools-bob", "b@example.example", "B")
            .unwrap()
            .id;
        let since = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
        for (user, bot, tool) in [
            (alice.as_str(), "main", "pdf_read"),
            (alice.as_str(), "main", "pdf_read"),
            (alice.as_str(), "other", "xlsx_read"),
            (bob.as_str(), "main", "deck_build"),
        ] {
            store
                .record_audit(
                    user,
                    "tool.completed",
                    Some(tool),
                    Some("task-1"),
                    None,
                    None,
                    None,
                    Some(&serde_json::json!({"bot": bot})),
                )
                .unwrap();
        }
        let main_tools = store
            .completed_tools_for_bot(&alice, "main", &since)
            .unwrap();
        assert_eq!(main_tools.len(), 1);
        assert!(main_tools.contains("pdf_read"));
        assert!(
            store
                .completed_tools_for_bot(&alice, "other", &since)
                .unwrap()
                .contains("xlsx_read")
        );
        assert!(
            store
                .completed_tools_for_bot(&bob, "main", &since)
                .unwrap()
                .contains("deck_build")
        );
        assert!(
            store
                .completed_tools_for_bot(&bob, "other", &since)
                .unwrap()
                .is_empty()
        );
    }
}
