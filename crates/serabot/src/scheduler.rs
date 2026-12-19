//! Durable routine scheduling.
//!
//! Routines are stored in SQLite, one row per owning user. A daily routine
//! owns at most one logical occurrence per local date, enforced by a
//! conditional `UPDATE ... RETURNING` on `last_run_for`. Downtime therefore
//! yields exactly one catch-up occurrence (the most recent one), never a
//! burst of missed runs.
//!
//! Routine claiming in [`due_routines`] is cross-user by design: the scheduler
//! service is shared, and each claimed routine carries its owning user so the
//! enqueued task runs under that user (phase 2 scoping).
//!
//! Local-time resolution uses chrono-tz:
//! * nonexistent local times (spring forward) shift forward past the gap;
//! * ambiguous local times (fall back) resolve to the earliest instant.

use chrono::{
    DateTime, Datelike, Duration, MappedLocalTime, NaiveDate, NaiveDateTime, NaiveTime,
    SecondsFormat, TimeZone, Utc, Weekday,
};
use chrono_tz::Tz;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::domain::new_id;
use crate::error::{Result, SeraError};
use crate::store::Store;

/// What the budget circuit breaker does with one due routine (0.75.4,
/// pillar 4). See [`budget_action_for_routine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoutineBudgetAction {
    /// Run the routine normally.
    Run,
    /// Run it on the policy's cheaper fallback route.
    Downgrade(crate::budget_policy::FallbackRoute),
    /// Skip this occurrence; the routine stays enabled and resumes when the
    /// budget resets or the mode changes.
    Skip,
}

/// The budget gate for one scheduled routine, checked by the scheduler
/// before it enqueues the occurrence. Interactive owner chat never passes
/// through this gate, so a tripped breaker cannot block it.
///
/// - Below 100% of the monthly budget (or with no budget): run.
/// - At 100% with `alert_only`: run — the warning is surfaced by
///   `GET /v1/budget` and the ops alert sweep, never by blocking work.
/// - At 100% with `downgrade_routines`: run on the policy's fallback route
///   when one is configured.
/// - At 100% with `pause_routines`: skip, unless the routine's config marks
///   it `"critical": true` — critical routines always run.
pub fn budget_action_for_routine(
    store: &Store,
    user_id: &str,
    routine_config: &Value,
) -> Result<RoutineBudgetAction> {
    let check = crate::budget_policy::check_budget(store, user_id, Utc::now())?;
    if check.status != crate::budget_policy::BudgetStatus::Critical {
        return Ok(RoutineBudgetAction::Run);
    }
    let policy = store.get_budget_policy(user_id)?;
    let critical = routine_config
        .get("critical")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(
        match crate::budget_policy::apply_budget_action(&check, policy.as_ref(), critical) {
            crate::budget_policy::BudgetAction::Run => RoutineBudgetAction::Run,
            crate::budget_policy::BudgetAction::Downgrade { route } => {
                RoutineBudgetAction::Downgrade(route)
            }
            crate::budget_policy::BudgetAction::Skip => RoutineBudgetAction::Skip,
        },
    )
}

/// A routine occurrence claimed by [`due_routines`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DueRoutine {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// Owning user: the task enqueued for this occurrence runs under this id.
    pub user_id: String,
    /// Local calendar date (`YYYY-MM-DD`) this occurrence belongs to.
    pub scheduled_for_local_date: String,
    /// Stored routine configuration (`time`, `timezone`).
    pub config: Value,
}

/// Number of consecutive failed runs after which a routine is auto-paused.
pub const ROUTINE_MAX_CONSECUTIVE_FAILURES: i64 = 3;

/// Enable or disable the acting user's routine without changing its schedule.
/// Re-enabling a routine clears any consecutive-failure auto-pause state.
pub fn set_routine_enabled(store: &Store, user_id: &str, name: &str, enabled: bool) -> Result<()> {
    let connection = store.connection()?;
    let changed = if enabled {
        connection.execute(
            "UPDATE routines
             SET enabled = 1, consecutive_failures = 0, paused_reason = NULL, updated_at = ?1
             WHERE name = ?2 AND user_id = ?3",
            params![utc_string(Utc::now()), name, user_id],
        )?
    } else {
        connection.execute(
            "UPDATE routines SET enabled = 0, updated_at = ?1 WHERE name = ?2 AND user_id = ?3",
            params![utc_string(Utc::now()), name, user_id],
        )?
    };
    if changed == 0 {
        return Err(SeraError::NotFound(format!("routine {name}")));
    }
    Ok(())
}

/// Create or update the acting user's daily routine without losing its run
/// history.
///
/// Repeated calls keep `last_run_for` and, unless the configured time or
/// timezone changed, preserve `next_run_at`. Preserving a past `next_run_at`
/// is what allows a missed occurrence to be caught up after downtime.
pub fn ensure_daily_routine(
    store: &Store,
    user_id: &str,
    name: &str,
    time_hhmm: &str,
    tz: Tz,
) -> Result<()> {
    if name.trim().is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(SeraError::Validation("invalid routine name".into()));
    }
    let time = parse_time(time_hhmm)?;
    let now = Utc::now();
    let now_string = utc_string(now);
    let next = next_occurrence(now, time, tz)
        .ok_or_else(|| SeraError::Internal("cannot compute the next routine occurrence".into()))?;
    let config = json!({
        "time": time.format("%H:%M").to_string(),
        "timezone": tz.name(),
    })
    .to_string();

    let connection = store.connection()?;
    let existing: Option<(String, String)> = connection
        .query_row(
            "SELECT next_run_at, config_json FROM routines WHERE name = ?1 AND user_id = ?2",
            params![name, user_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    match existing {
        None => {
            connection.execute(
                "INSERT INTO routines(
                    id, name, kind, enabled, next_run_at, last_run_for,
                    config_json, created_at, updated_at, user_id
                 ) VALUES (?1, ?2, 'daily', 1, ?3, NULL, ?4, ?5, ?5, ?6)",
                params![
                    new_id(),
                    name,
                    utc_string(next),
                    config,
                    now_string,
                    user_id
                ],
            )?;
        }
        Some((old_next, old_config)) => {
            let old: Option<Value> = serde_json::from_str(&old_config).ok();
            let old_time = old
                .as_ref()
                .and_then(|value| value.get("time"))
                .and_then(Value::as_str)
                .and_then(|value| parse_time(value).ok());
            let old_timezone = old
                .as_ref()
                .and_then(|value| value.get("timezone"))
                .and_then(Value::as_str);
            // Keep a past next_run_at when nothing scheduling-related changed
            // so a missed run can still be caught up.
            let next_run_at = if old_time == Some(time) && old_timezone == Some(tz.name()) {
                old_next
            } else {
                utc_string(next)
            };
            let mut merged = old
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            merged.insert("time".to_owned(), json!(time.format("%H:%M").to_string()));
            merged.insert("timezone".to_owned(), json!(tz.name()));
            let merged_config = Value::Object(merged).to_string();
            connection.execute(
                "UPDATE routines
                 SET kind = 'daily', config_json = ?1, next_run_at = ?2, updated_at = ?3
                 WHERE name = ?4 AND user_id = ?5",
                params![merged_config, next_run_at, now_string, name, user_id],
            )?;
        }
    }
    Ok(())
}

/// Create or update any member routine with explicit schedule `kind` (`daily`,
/// `weekdays`, `weekly`, `interval`), preserving existing metadata fields
/// (`label`, `prompt`, `bot`) and avoiding duplicate triggers when scheduling
/// configuration did not change.
#[allow(clippy::too_many_arguments)]
pub fn ensure_routine_schedule(
    store: &Store,
    user_id: &str,
    name: &str,
    kind: &str,
    time_hhmm: Option<&str>,
    tz: Tz,
    days: Option<&[String]>,
    interval_minutes: Option<i64>,
) -> Result<()> {
    if name.trim().is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(SeraError::Validation("invalid routine name".into()));
    }
    let kind_norm = kind.trim().to_ascii_lowercase();
    let now = Utc::now();
    let now_string = utc_string(now);

    let (next_dt, schedule_fields) = match kind_norm.as_str() {
        "daily" => {
            let time = parse_time(time_hhmm.unwrap_or("08:00"))?;
            let next = next_occurrence(now, time, tz).ok_or_else(|| {
                SeraError::Internal("cannot compute next daily occurrence".into())
            })?;
            (
                next,
                json!({
                    "time": time.format("%H:%M").to_string(),
                    "timezone": tz.name(),
                }),
            )
        }
        "weekdays" => {
            let time = parse_time(time_hhmm.unwrap_or("08:00"))?;
            const WEEKDAYS: [Weekday; 5] = [
                Weekday::Mon,
                Weekday::Tue,
                Weekday::Wed,
                Weekday::Thu,
                Weekday::Fri,
            ];
            let next = next_occurrence_for_days(now, time, tz, &WEEKDAYS).ok_or_else(|| {
                SeraError::Internal("cannot compute next weekdays occurrence".into())
            })?;
            (
                next,
                json!({
                    "time": time.format("%H:%M").to_string(),
                    "timezone": tz.name(),
                }),
            )
        }
        "weekly" => {
            let time = parse_time(time_hhmm.unwrap_or("08:00"))?;
            let raw_days: Vec<String> = days
                .map(|list| list.to_vec())
                .filter(|list| !list.is_empty())
                .unwrap_or_else(|| vec!["mon".into()]);
            let day_val = Value::Array(raw_days.iter().map(|d| Value::String(d.clone())).collect());
            let parsed_days = parse_weekdays(Some(&day_val));
            let canonical_days: Vec<String> = parsed_days
                .iter()
                .map(|d| {
                    match d {
                        Weekday::Mon => "mon",
                        Weekday::Tue => "tue",
                        Weekday::Wed => "wed",
                        Weekday::Thu => "thu",
                        Weekday::Fri => "fri",
                        Weekday::Sat => "sat",
                        Weekday::Sun => "sun",
                    }
                    .to_owned()
                })
                .collect();
            let next = next_occurrence_for_days(now, time, tz, &parsed_days).ok_or_else(|| {
                SeraError::Internal("cannot compute next weekly occurrence".into())
            })?;
            (
                next,
                json!({
                    "time": time.format("%H:%M").to_string(),
                    "timezone": tz.name(),
                    "days": canonical_days,
                }),
            )
        }
        "interval" => {
            let minutes = interval_minutes.unwrap_or(60).clamp(15, 10_080);
            let next = now + Duration::minutes(minutes);
            (
                next,
                json!({
                    "interval_minutes": minutes,
                    "timezone": tz.name(),
                }),
            )
        }
        other => {
            return Err(SeraError::Validation(format!(
                "unsupported routine kind '{other}'; expected daily, weekdays, weekly, or interval"
            )));
        }
    };

    let connection = store.connection()?;
    let existing: Option<(String, String, String)> = connection
        .query_row(
            "SELECT kind, next_run_at, config_json FROM routines WHERE name = ?1 AND user_id = ?2",
            params![name, user_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;

    match existing {
        None => {
            connection.execute(
                "INSERT INTO routines(
                    id, name, kind, enabled, next_run_at, last_run_for,
                    config_json, created_at, updated_at, user_id
                 ) VALUES (?1, ?2, ?3, 1, ?4, NULL, ?5, ?6, ?6, ?7)",
                params![
                    new_id(),
                    name,
                    kind_norm,
                    utc_string(next_dt),
                    schedule_fields.to_string(),
                    now_string,
                    user_id,
                ],
            )?;
        }
        Some((old_kind, old_next, old_config)) => {
            let old: Option<Value> = serde_json::from_str(&old_config).ok();
            let mut merged = old
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let same_schedule = old_kind == kind_norm
                && old.as_ref().is_some_and(|v| match kind_norm.as_str() {
                    "interval" => {
                        v.get("interval_minutes") == schedule_fields.get("interval_minutes")
                            && v.get("timezone") == schedule_fields.get("timezone")
                    }
                    "weekly" => {
                        v.get("time") == schedule_fields.get("time")
                            && v.get("timezone") == schedule_fields.get("timezone")
                            && v.get("days") == schedule_fields.get("days")
                    }
                    _ => {
                        v.get("time") == schedule_fields.get("time")
                            && v.get("timezone") == schedule_fields.get("timezone")
                    }
                });
            let next_run_at = if same_schedule {
                old_next
            } else {
                utc_string(next_dt)
            };
            if kind_norm != "weekly" {
                merged.remove("days");
            }
            if kind_norm != "interval" {
                merged.remove("interval_minutes");
            } else {
                merged.remove("time");
            }
            if let Some(obj) = schedule_fields.as_object() {
                for (k, v) in obj {
                    merged.insert(k.clone(), v.clone());
                }
            }
            let merged_config = Value::Object(merged).to_string();
            connection.execute(
                "UPDATE routines
                 SET kind = ?1, config_json = ?2, next_run_at = ?3, updated_at = ?4
                 WHERE name = ?5 AND user_id = ?6",
                params![
                    kind_norm,
                    merged_config,
                    next_run_at,
                    now_string,
                    name,
                    user_id
                ],
            )?;
        }
    }
    Ok(())
}

/// Claim all enabled routines whose latest local occurrence has not been run
/// for its date yet. Claiming is atomic per routine and cross-user by design:
/// the scheduler service is shared, and every claimed occurrence carries its
/// owning user so the enqueued task runs under it.
fn routine_timezone(config: &Value, fallback: Tz) -> Tz {
    config
        .get("timezone")
        .or_else(|| config.get("tz"))
        .and_then(Value::as_str)
        .and_then(|value| value.parse().ok())
        .unwrap_or(fallback)
}

pub fn due_routines(store: &Store, now: DateTime<Utc>, fallback_tz: Tz) -> Result<Vec<DueRoutine>> {
    let connection = store.connection()?;
    let routines: Vec<(String, String, String, String, String)> = {
        let mut statement = connection.prepare(
            "SELECT r.id, r.kind, r.config_json, r.next_run_at, r.user_id
             FROM routines r
             LEFT JOIN user_automation_state uas ON uas.user_id = r.user_id
             WHERE r.enabled = 1 AND uas.frozen_at IS NULL
             ORDER BY r.name ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };

    let now_string = utc_string(now);
    let mut due = Vec::new();

    for (id, kind, config_json, next_run_at, user_id) in routines {
        // A future next_run_at means the routine has not become due yet.
        if parse_utc(&next_run_at).is_some_and(|next| next > now) {
            continue;
        }

        let config: Value = serde_json::from_str(&config_json).unwrap_or(Value::Null);
        let tz = routine_timezone(&config, fallback_tz);

        let (occurrence_key, local_date_string, next_run_at) = match kind.as_str() {
            "interval" => {
                let minutes = config
                    .get("interval_minutes")
                    .or_else(|| config.get("minutes"))
                    .and_then(Value::as_i64)
                    .unwrap_or(60)
                    .clamp(1, 10_080);
                let occ = utc_string(now);
                let local_date = now.with_timezone(&tz).format("%Y-%m-%d").to_string();
                let next = utc_string(now + Duration::minutes(minutes));
                (occ, local_date, next)
            }
            "weekdays" => {
                let Some(time) = config
                    .get("time")
                    .and_then(Value::as_str)
                    .and_then(|value| parse_time(value).ok())
                else {
                    continue;
                };
                const WEEKDAYS: [Weekday; 5] = [
                    Weekday::Mon,
                    Weekday::Tue,
                    Weekday::Wed,
                    Weekday::Thu,
                    Weekday::Fri,
                ];
                let Some((_occurrence, local_date)) =
                    latest_occurrence_for_days(now, time, tz, &WEEKDAYS)
                else {
                    continue;
                };
                let date_str = local_date.format("%Y-%m-%d").to_string();
                let next = next_occurrence_for_days(now, time, tz, &WEEKDAYS)
                    .map(utc_string)
                    .unwrap_or_else(|| now_string.clone());
                (date_str.clone(), date_str, next)
            }
            "weekly" => {
                let Some(time) = config
                    .get("time")
                    .and_then(Value::as_str)
                    .and_then(|value| parse_time(value).ok())
                else {
                    continue;
                };
                let days = parse_weekdays(config.get("days"));
                let Some((_occurrence, local_date)) =
                    latest_occurrence_for_days(now, time, tz, &days)
                else {
                    continue;
                };
                let date_str = local_date.format("%Y-%m-%d").to_string();
                let next = next_occurrence_for_days(now, time, tz, &days)
                    .map(utc_string)
                    .unwrap_or_else(|| now_string.clone());
                (date_str.clone(), date_str, next)
            }
            _ => {
                let Some(time) = config
                    .get("time")
                    .and_then(Value::as_str)
                    .and_then(|value| parse_time(value).ok())
                else {
                    continue;
                };
                let Some((_occurrence, local_date)) = latest_occurrence(now, time, tz) else {
                    continue;
                };
                let date_str = local_date.format("%Y-%m-%d").to_string();
                let next = next_occurrence(now, time, tz)
                    .map(utc_string)
                    .unwrap_or_else(|| now_string.clone());
                (date_str.clone(), date_str, next)
            }
        };

        // One conditional statement both checks and claims. Concurrent
        // callers serialize in SQLite; only the first update sees a smaller
        // last_run_for and returns a row.
        let claimed: Option<(String, String, String, String)> = connection
            .query_row(
                "UPDATE routines
                 SET last_run_for = ?1, next_run_at = ?2, updated_at = ?3
                 WHERE id = ?4 AND enabled = 1
                   AND (last_run_for IS NULL OR last_run_for < ?1)
                 RETURNING id, name, kind, config_json",
                params![occurrence_key, next_run_at, now_string, id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;

        if let Some((id, name, kind, config_json)) = claimed {
            due.push(DueRoutine {
                id,
                name,
                kind,
                user_id,
                scheduled_for_local_date: local_date_string,
                config: serde_json::from_str(&config_json).unwrap_or(Value::Null),
            });
        }
    }

    Ok(due)
}

fn parse_time(value: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M")
        .map_err(|_| SeraError::Validation(format!("invalid HH:MM routine time: {value:?}")))
}

fn parse_utc(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn utc_string(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn resolve_local(naive: NaiveDateTime, tz: Tz) -> Option<DateTime<Tz>> {
    match tz.from_local_datetime(&naive) {
        MappedLocalTime::Single(value) => Some(value),
        // Ambiguous wall clock (fall back): earliest occurrence wins.
        MappedLocalTime::Ambiguous(earliest, latest) => Some(earliest.min(latest)),
        // Nonexistent wall clock (spring forward): shift forward past the gap.
        // European gaps are one hour; try a few hours for unusual zones.
        MappedLocalTime::None => {
            for hours in 1..=4 {
                let shifted = naive.checked_add_signed(Duration::hours(hours))?;
                match tz.from_local_datetime(&shifted) {
                    MappedLocalTime::Single(value) => return Some(value),
                    MappedLocalTime::Ambiguous(earliest, latest) => {
                        return Some(earliest.min(latest));
                    }
                    MappedLocalTime::None => {}
                }
            }
            None
        }
    }
}

/// Most recent local occurrence at or before `now`, with its local date.
fn latest_occurrence(
    now: DateTime<Utc>,
    time: NaiveTime,
    tz: Tz,
) -> Option<(DateTime<Utc>, NaiveDate)> {
    let local_now = now.with_timezone(&tz);
    let today = local_now.date_naive();
    if let Some(candidate) = resolve_local(today.and_time(time), tz) {
        let candidate = candidate.with_timezone(&Utc);
        if candidate <= now {
            return Some((candidate, today));
        }
    }
    let previous = today.pred_opt()?;
    let candidate = resolve_local(previous.and_time(time), tz)?;
    Some((candidate.with_timezone(&Utc), previous))
}

/// Next local occurrence strictly after `now`.
fn next_occurrence(now: DateTime<Utc>, time: NaiveTime, tz: Tz) -> Option<DateTime<Utc>> {
    let local_now = now.with_timezone(&tz);
    let today = local_now.date_naive();
    if let Some(candidate) = resolve_local(today.and_time(time), tz) {
        let candidate = candidate.with_timezone(&Utc);
        if candidate > now {
            return Some(candidate);
        }
    }
    let tomorrow = today.checked_add_signed(Duration::days(1))?;
    resolve_local(tomorrow.and_time(time), tz).map(|value| value.with_timezone(&Utc))
}

fn parse_weekdays(raw: Option<&Value>) -> Vec<Weekday> {
    let mut days = Vec::new();
    if let Some(arr) = raw.and_then(Value::as_array) {
        for item in arr {
            let parsed = if let Some(s) = item.as_str() {
                match s.trim().to_ascii_lowercase().as_str() {
                    "mon" | "monday" => Some(Weekday::Mon),
                    "tue" | "tuesday" => Some(Weekday::Tue),
                    "wed" | "wednesday" => Some(Weekday::Wed),
                    "thu" | "thursday" => Some(Weekday::Thu),
                    "fri" | "friday" => Some(Weekday::Fri),
                    "sat" | "saturday" => Some(Weekday::Sat),
                    "sun" | "sunday" => Some(Weekday::Sun),
                    _ => None,
                }
            } else if let Some(n) = item.as_u64() {
                match n {
                    0 | 7 => Some(Weekday::Sun),
                    1 => Some(Weekday::Mon),
                    2 => Some(Weekday::Tue),
                    3 => Some(Weekday::Wed),
                    4 => Some(Weekday::Thu),
                    5 => Some(Weekday::Fri),
                    6 => Some(Weekday::Sat),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(day) = parsed
                && !days.contains(&day)
            {
                days.push(day);
            }
        }
    }
    if days.is_empty() {
        days.push(Weekday::Mon);
    }
    days
}

fn latest_occurrence_for_days(
    now: DateTime<Utc>,
    time: NaiveTime,
    tz: Tz,
    allowed: &[Weekday],
) -> Option<(DateTime<Utc>, NaiveDate)> {
    let local_now = now.with_timezone(&tz);
    let today = local_now.date_naive();
    for offset in 0..=7 {
        let date = today.checked_sub_signed(Duration::days(offset))?;
        if !allowed.contains(&date.weekday()) {
            continue;
        }
        if let Some(candidate) = resolve_local(date.and_time(time), tz) {
            let candidate = candidate.with_timezone(&Utc);
            if candidate <= now {
                return Some((candidate, date));
            }
        }
    }
    None
}

fn next_occurrence_for_days(
    now: DateTime<Utc>,
    time: NaiveTime,
    tz: Tz,
    allowed: &[Weekday],
) -> Option<DateTime<Utc>> {
    let local_now = now.with_timezone(&tz);
    let today = local_now.date_naive();
    for offset in 0..=8 {
        let date = today.checked_add_signed(Duration::days(offset))?;
        if !allowed.contains(&date.weekday()) {
            continue;
        }
        if let Some(candidate) = resolve_local(date.and_time(time), tz) {
            let candidate = candidate.with_timezone(&Utc);
            if candidate > now {
                return Some(candidate);
            }
        }
    }
    None
}

/// Claim due `scheduled_mail` rows (`status = 'pending'` and `send_at <= now_unix`),
/// re-scan against the blocklist, send via `mail::send_account_mail`, and mark
/// each row `sent` or `failed`.
pub async fn process_due_scheduled_mail(
    store: &Store,
    secrets: &crate::user_secrets::UserSecrets,
    artifacts: &crate::maker::ArtifactStore,
    policy: &crate::policy::Policy,
    now_unix: i64,
) -> Result<usize> {
    let due = store.claim_due_scheduled_mail(now_unix, 20)?;
    let mut processed = 0usize;
    for row in due {
        let account = (!row.account_label.is_empty()).then_some(row.account_label.as_str());
        // Never send a message that should carry files without them: if the list cannot
        // be read, the send goes back to be retried.
        let attachment_hashes = match store.scheduled_mail_attachments(&row.id) {
            Ok(hashes) => hashes,
            Err(error) => {
                let _ = store.retry_or_fail_scheduled_mail(
                    &row.id,
                    &error.to_string(),
                    true,
                    Utc::now().timestamp(),
                );
                processed += 1;
                continue;
            }
        };
        let res = crate::mail::send_account_mail(
            secrets,
            store,
            artifacts,
            policy,
            crate::mail::SendAccountMailParams {
                user_id: &row.user_id,
                account,
                to: &row.to,
                cc: &row.cc,
                bcc: &row.bcc,
                subject: &row.subject,
                body: &row.body,
                body_html: row.body_html.as_deref(),
                in_reply_to: None,
                references: None,
                attachment_hashes: &attachment_hashes,
            },
        )
        .await;
        match res {
            Ok(sent) => {
                if let Err(error) = store.complete_scheduled_mail(&row.id, Utc::now().timestamp()) {
                    // The mail went out; say so loudly so it is not sent a second time by hand.
                    tracing::error!(%error, id = %row.id, "scheduled mail was sent but not marked sent");
                }
                let _ = store.record_audit(
                    &row.user_id,
                    "mail.scheduled_sent",
                    Some("mail"),
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({
                        "id": row.id,
                        "account": account,
                        "to_count": sent.to_count,
                    })),
                );
            }
            Err(error) => {
                let msg = error.to_string();
                // Network and temporary 4xx SMTP trouble is worth retrying; permanent
                // 5xx SMTP rejections, blocklist hits, or validation errors will fail the same way.
                let transient = matches!(error, crate::error::SeraError::External(_))
                    && !crate::mail::is_permanent_smtp_error(&error);
                let status = store
                    .retry_or_fail_scheduled_mail(&row.id, &msg, transient, Utc::now().timestamp())
                    .unwrap_or("failed");
                let action = if status == "pending" {
                    "mail.scheduled_retry"
                } else {
                    "mail.scheduled_failed"
                };
                let _ = store.record_audit(
                    &row.user_id,
                    action,
                    Some("mail"),
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({
                        "id": row.id,
                        "account": account,
                        "error": msg,
                    })),
                );
            }
        }
        processed += 1;
    }
    Ok(processed)
}

/// Wake snoozed messages whose time has come: the snooze row is removed (so the
/// message reappears in its folder) and the message is marked unread on a best-effort
/// basis.
pub async fn process_due_snoozes(
    store: &Store,
    secrets: &crate::user_secrets::UserSecrets,
    now_unix: i64,
) -> Result<usize> {
    let due = store.claim_due_snoozes(now_unix, 50)?;
    for row in &due {
        let account = (!row.account_label.is_empty()).then_some(row.account_label.as_str());
        if let Ok(Some(creds)) = crate::mail::load_credentials(secrets, &row.user_id, account)
            && let Err(error) =
                crate::mail::imap_flag(&creds, &row.folder, row.uid, Some(false), None).await
        {
            tracing::warn!(%error, "could not mark a woken message unread");
        }
        let _ = store.record_audit(
            &row.user_id,
            "mail.snooze_woke",
            Some("mail"),
            None,
            None,
            None,
            None,
            Some(&json!({ "account": account, "folder": row.folder, "uid": row.uid })),
        );
    }
    Ok(due.len())
}

/// Shared wake signal for the scheduled mail loop so newly queued or
/// `send-now` emails dispatch without waiting for the next timer tick.
pub fn scheduled_mail_wake() -> &'static std::sync::Arc<tokio::sync::Notify> {
    static WAKE: std::sync::OnceLock<std::sync::Arc<tokio::sync::Notify>> =
        std::sync::OnceLock::new();
    WAKE.get_or_init(|| std::sync::Arc::new(tokio::sync::Notify::new()))
}

fn has_imminent_scheduled_mail(store: &Store, horizon_unix: i64) -> bool {
    let Ok(conn) = store.connection() else {
        return false;
    };
    conn.query_row(
        "SELECT 1 FROM scheduled_mail WHERE status = 'pending' AND send_at <= ?1 LIMIT 1",
        params![horizon_unix],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

/// Background loop (2s while a pending email is due within 30s, otherwise 30s,
/// plus immediate wake via [`scheduled_mail_wake`]) that delivers due scheduled
/// emails, wakes snoozed messages, and fails sends that a restart left
/// half-done.
pub async fn run_scheduled_mail_loop(
    store: Store,
    secrets: std::sync::Arc<crate::user_secrets::UserSecrets>,
    artifacts: std::sync::Arc<crate::maker::ArtifactStore>,
    policy: crate::policy::Policy,
    shutdown: tokio_util::sync::CancellationToken,
) -> Result<()> {
    run_scheduled_mail_loop_with_wake(
        store,
        secrets,
        artifacts,
        policy,
        shutdown,
        Some(scheduled_mail_wake().clone()),
    )
    .await
}

/// Same as [`run_scheduled_mail_loop`], accepting an explicit `mail_wake`
/// notifier.
pub async fn run_scheduled_mail_loop_with_wake(
    store: Store,
    secrets: std::sync::Arc<crate::user_secrets::UserSecrets>,
    artifacts: std::sync::Arc<crate::maker::ArtifactStore>,
    policy: crate::policy::Policy,
    shutdown: tokio_util::sync::CancellationToken,
    mail_wake: Option<std::sync::Arc<tokio::sync::Notify>>,
) -> Result<()> {
    let wake = mail_wake.unwrap_or_else(|| scheduled_mail_wake().clone());
    loop {
        let now_unix = Utc::now().timestamp();
        let delay = if has_imminent_scheduled_mail(&store, now_unix + 30) {
            std::time::Duration::from_secs(2)
        } else {
            std::time::Duration::from_secs(30)
        };
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(delay) => {}
            _ = wake.notified() => {}
        }
        let now_unix = Utc::now().timestamp();
        if let Err(error) = store.recover_stale_scheduled_mail(now_unix) {
            tracing::warn!(%error, "stale scheduled mail recovery failed");
        }
        if let Err(error) = process_due_snoozes(&store, &secrets, now_unix).await {
            tracing::warn!(%error, "snooze wake check failed");
        }
        if let Err(error) =
            process_due_scheduled_mail(&store, &secrets, &artifacts, &policy, now_unix).await
        {
            tracing::warn!(%error, "scheduled mail check failed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        // File-backed pool (max 8) avoids r2d2 exhaustion in `due_routines`, which
        // holds one connection for the whole claim loop while helpers may need another.
        Store::open(
            std::env::temp_dir().join(format!("serabot-scheduler-test-{}.db", new_id())),
            384,
            5000,
        )
        .unwrap()
    }

    /// The acting user for the scheduled routines.
    fn admin(store: &Store) -> String {
        store.admin_user_id().unwrap()
    }

    fn rome() -> Tz {
        "Europe/Rome".parse().unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_routine(
        store: &Store,
        user_id: &str,
        name: &str,
        time: &str,
        timezone: &str,
        enabled: bool,
        next_run_at: DateTime<Utc>,
        last_run_for: Option<&str>,
    ) {
        let connection = store.connection().unwrap();
        connection
            .execute(
                "INSERT INTO routines(
                    id, name, kind, enabled, next_run_at, last_run_for,
                    config_json, created_at, updated_at, user_id
                 ) VALUES (?1, ?2, 'daily', ?3, ?4, ?5, ?6, ?7, ?7, ?8)",
                params![
                    new_id(),
                    name,
                    enabled as i64,
                    utc_string(next_run_at),
                    last_run_for,
                    json!({"time": time, "timezone": timezone}).to_string(),
                    utc_string(Utc::now()),
                    user_id
                ],
            )
            .unwrap();
    }

    fn stored_next_run(store: &Store, name: &str) -> String {
        let connection = store.connection().unwrap();
        connection
            .query_row(
                "SELECT next_run_at FROM routines WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn ensure_is_idempotent_and_validates_input() {
        let store = store();
        let admin = admin(&store);
        ensure_daily_routine(&store, &admin, "morning-brief", "08:00", rome()).unwrap();
        ensure_daily_routine(&store, &admin, "morning-brief", "08:00", rome()).unwrap();

        {
            let connection = store.connection().unwrap();
            let count: i64 = connection
                .query_row("SELECT COUNT(*) FROM routines", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }

        assert!(ensure_daily_routine(&store, &admin, "broken", "25:99", rome()).is_err());
        assert!(ensure_daily_routine(&store, &admin, "", "08:00", rome()).is_err());
    }

    #[test]
    fn claims_only_one_occurrence_per_local_date() {
        let store = store();
        let now = Utc.with_ymd_and_hms(2026, 10, 28, 12, 0, 0).unwrap();
        insert_routine(
            &store,
            &admin(&store),
            "daily",
            "08:00",
            "Europe/Rome",
            true,
            Utc.with_ymd_and_hms(2026, 10, 1, 6, 0, 0).unwrap(),
            None,
        );

        let first = due_routines(&store, now, rome()).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].scheduled_for_local_date, "2026-10-28");

        let second = due_routines(&store, now, rome()).unwrap();
        assert!(second.is_empty());
    }

    #[test]
    fn catches_up_once_after_downtime() {
        let store = store();
        let now = Utc.with_ymd_and_hms(2026, 10, 28, 12, 0, 0).unwrap();
        insert_routine(
            &store,
            &admin(&store),
            "daily",
            "08:00",
            "Europe/Rome",
            true,
            Utc.with_ymd_and_hms(2026, 10, 20, 6, 0, 0).unwrap(),
            Some("2026-10-20"),
        );

        let due = due_routines(&store, now, rome()).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].scheduled_for_local_date, "2026-10-28");
        assert!(due_routines(&store, now, rome()).unwrap().is_empty());
    }

    #[test]
    fn disabled_routines_are_never_due() {
        let store = store();
        let now = Utc.with_ymd_and_hms(2026, 10, 28, 12, 0, 0).unwrap();
        insert_routine(
            &store,
            &admin(&store),
            "disabled",
            "08:00",
            "Europe/Rome",
            false,
            Utc.with_ymd_and_hms(2026, 10, 1, 6, 0, 0).unwrap(),
            None,
        );
        assert!(due_routines(&store, now, rome()).unwrap().is_empty());
    }

    #[test]
    fn spring_forward_shifts_nonexistent_time_forward() {
        let store = store();
        // 2026-03-29 04:00 CEST = 02:00 UTC. The configured 02:30 does not
        // exist that day and must shift forward to 03:30 CEST (01:30 UTC).
        let now = Utc.with_ymd_and_hms(2026, 3, 29, 2, 0, 0).unwrap();
        insert_routine(
            &store,
            &admin(&store),
            "dst",
            "02:30",
            "Europe/Rome",
            true,
            Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap(),
            None,
        );

        let due = due_routines(&store, now, rome()).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].scheduled_for_local_date, "2026-03-29");
        // Next day 02:30 CEST is 00:30 UTC.
        assert!(
            stored_next_run(&store, "dst").starts_with("2026-03-30T00:30"),
            "{}",
            stored_next_run(&store, "dst")
        );
    }

    #[test]
    fn due_routines_honour_each_rows_timezone() {
        let store = store();
        let admin = admin(&store);
        let now = Utc.with_ymd_and_hms(2026, 10, 28, 12, 0, 0).unwrap();
        insert_routine(
            &store,
            &admin,
            "tokyo_brief",
            "09:00",
            "Asia/Tokyo",
            true,
            Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(),
            None,
        );
        let due = due_routines(&store, now, rome()).unwrap();
        assert!(
            due.iter().any(|routine| routine.name == "tokyo_brief"),
            "tokyo-local 09:00 should be due when fallback is Rome"
        );
    }

    #[test]
    fn fall_back_chooses_earliest_ambiguous_occurrence() {
        let store = store();
        // 2026-10-25 02:30 occurs twice in Rome. 00:45 UTC is 02:45 CEST,
        // after the first (earliest) occurrence but before the second, so the
        // routine must already be due.
        let now = Utc.with_ymd_and_hms(2026, 10, 25, 0, 45, 0).unwrap();
        insert_routine(
            &store,
            &admin(&store),
            "dst",
            "02:30",
            "Europe/Rome",
            true,
            Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(),
            None,
        );

        let due = due_routines(&store, now, rome()).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].scheduled_for_local_date, "2026-10-25");
        // Next occurrence is the next day at 02:30 CET (01:30 UTC).
        assert!(
            stored_next_run(&store, "dst").starts_with("2026-10-26T01:30"),
            "{}",
            stored_next_run(&store, "dst")
        );
    }

    /// Two users may own a routine of the same name; the shared scheduler
    /// claims each occurrence under the routine's owning user, so the
    /// enqueued task runs in the right scope.
    #[test]
    fn claiming_returns_each_routines_owning_user() {
        let store = store();
        let admin = admin(&store);
        let member = store
            .create_user("microsoft:schedule-member", "s@example.example", "S")
            .unwrap();
        let now = Utc.with_ymd_and_hms(2026, 10, 28, 12, 0, 0).unwrap();
        insert_routine(
            &store,
            &admin,
            "morning_brief",
            "08:00",
            "Europe/Rome",
            true,
            Utc.with_ymd_and_hms(2026, 10, 1, 6, 0, 0).unwrap(),
            None,
        );
        insert_routine(
            &store,
            &member.id,
            "morning_brief",
            "08:00",
            "Europe/Rome",
            true,
            Utc.with_ymd_and_hms(2026, 10, 1, 6, 0, 0).unwrap(),
            None,
        );

        let due = due_routines(&store, now, rome()).unwrap();
        assert_eq!(due.len(), 2);
        let mut owners: Vec<&str> = due.iter().map(|routine| routine.user_id.as_str()).collect();
        owners.sort();
        assert_eq!(owners, vec![admin.as_str(), member.id.as_str()]);
        // The same-name routines stayed distinct rows for each owner.
        let count: i64 = store
            .connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM routines", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn due_routines_supports_weekdays_weekly_and_interval() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let conn = store.connection().unwrap();
        let past = utc_string(Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap());
        let now_str = utc_string(Utc::now());

        // 2026-10-31 is Saturday.
        let saturday = Utc.with_ymd_and_hms(2026, 10, 31, 10, 0, 0).unwrap();

        conn.execute(
            "INSERT INTO routines(id, name, kind, enabled, next_run_at, last_run_for, config_json, created_at, updated_at, user_id)
             VALUES ('r-wd', 'wd', 'weekdays', 1, ?1, NULL, '{\"time\":\"08:00\",\"timezone\":\"UTC\"}', ?2, ?2, ?3)",
            params![past, now_str, admin],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO routines(id, name, kind, enabled, next_run_at, last_run_for, config_json, created_at, updated_at, user_id)
             VALUES ('r-wk', 'wk', 'weekly', 1, ?1, NULL, '{\"time\":\"08:00\",\"timezone\":\"UTC\",\"days\":[\"sat\"]}', ?2, ?2, ?3)",
            params![past, now_str, admin],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO routines(id, name, kind, enabled, next_run_at, last_run_for, config_json, created_at, updated_at, user_id)
             VALUES ('r-iv', 'iv', 'interval', 1, ?1, NULL, '{\"interval_minutes\":15,\"timezone\":\"UTC\"}', ?2, ?2, ?3)",
            params![past, now_str, admin],
        )
        .unwrap();
        drop(conn);

        let due = due_routines(&store, saturday, rome()).unwrap();
        assert_eq!(due.len(), 3);

        let wd = due.iter().find(|r| r.name == "wd").unwrap();
        assert_eq!(wd.scheduled_for_local_date, "2026-10-30"); // Friday
        let wk = due.iter().find(|r| r.name == "wk").unwrap();
        assert_eq!(wk.scheduled_for_local_date, "2026-10-31"); // Saturday

        // Interval should now have next_run_at 15 minutes in the future, so not due 5m later.
        let later_5m = saturday + Duration::minutes(5);
        assert!(due_routines(&store, later_5m, rome()).unwrap().is_empty());

        // And due again 16 minutes later.
        let later_16m = saturday + Duration::minutes(16);
        let due_again = due_routines(&store, later_16m, rome()).unwrap();
        assert_eq!(due_again.len(), 1);
        assert_eq!(due_again[0].name, "iv");
    }

    #[test]
    fn ensure_routine_schedule_handles_all_kinds_and_preserves_metadata() {
        let store = store();
        let admin = admin(&store);

        ensure_routine_schedule(
            &store,
            &admin,
            "custom_daily",
            "daily",
            Some("09:30"),
            rome(),
            None,
            None,
        )
        .unwrap();
        ensure_routine_schedule(
            &store,
            &admin,
            "custom_weekdays",
            "weekdays",
            Some("08:15"),
            rome(),
            None,
            None,
        )
        .unwrap();
        let days = vec!["mon".to_owned(), "fri".to_owned()];
        ensure_routine_schedule(
            &store,
            &admin,
            "custom_weekly",
            "weekly",
            Some("14:00"),
            rome(),
            Some(&days),
            None,
        )
        .unwrap();
        ensure_routine_schedule(
            &store,
            &admin,
            "custom_interval",
            "interval",
            None,
            rome(),
            None,
            Some(30),
        )
        .unwrap();

        // Preserve metadata (label, prompt, bot) and unchanged next_run_at when re-saving identical schedule.
        store
            .update_routine_custom_fields(
                &admin,
                "custom_weekly",
                Some("Weekly Audit"),
                Some("Summarize workspace status"),
                Some("analyst"),
            )
            .unwrap();
        let before = store
            .list_routines(&admin)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "custom_weekly")
            .unwrap();
        ensure_routine_schedule(
            &store,
            &admin,
            "custom_weekly",
            "weekly",
            Some("14:00"),
            rome(),
            Some(&days),
            None,
        )
        .unwrap();
        let after = store
            .list_routines(&admin)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "custom_weekly")
            .unwrap();
        assert_eq!(after.next_run_at, before.next_run_at);
        assert_eq!(after.config["label"], "Weekly Audit");
        assert_eq!(after.config["prompt"], "Summarize workspace status");
        assert_eq!(after.config["bot"], "analyst");
        assert_eq!(after.config["days"], json!(["mon", "fri"]));
        assert_eq!(after.config["time"], "14:00");

        let iv = store
            .list_routines(&admin)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "custom_interval")
            .unwrap();
        assert_eq!(iv.config["interval_minutes"], 30);

        assert!(
            ensure_routine_schedule(
                &store,
                &admin,
                "custom_bad",
                "hourly",
                None,
                rome(),
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn automation_freeze_skips_due_and_thaw_preserves_failure_pause() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let past = Utc::now() - Duration::minutes(10);
        ensure_routine_schedule(
            &store,
            &admin,
            "custom_healthy",
            "daily",
            Some("08:00"),
            rome(),
            None,
            None,
        )
        .unwrap();
        ensure_routine_schedule(
            &store,
            &admin,
            "custom_broken",
            "daily",
            Some("09:00"),
            rome(),
            None,
            None,
        )
        .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE routines SET next_run_at = ?1 WHERE user_id = ?2",
                rusqlite::params![utc_string(past), admin],
            )
            .unwrap();
        // Simulate 3-strike failure pause on custom_broken.
        for _ in 0..3 {
            let run = store
                .record_routine_run_start(&admin, "custom_broken")
                .unwrap();
            store
                .record_routine_run_finish(&admin, &run, "failed", None, Some("boom"))
                .unwrap();
        }
        // Confirm initial states prior to freezing (without claiming today's occurrence yet).
        let before = store.list_routines(&admin).unwrap();
        assert!(
            before
                .iter()
                .find(|r| r.name == "custom_healthy")
                .unwrap()
                .enabled
        );
        assert!(
            !before
                .iter()
                .find(|r| r.name == "custom_broken")
                .unwrap()
                .enabled
        );

        let frozen = store.freeze_automation(&admin, "Emergency stop").unwrap();
        assert!(frozen.frozen);
        assert_eq!(frozen.frozen_routines, vec!["custom_healthy".to_string()]);
        assert!(due_routines(&store, Utc::now(), rome()).unwrap().is_empty());

        let thawed = store.thaw_automation(&admin).unwrap();
        assert!(!thawed.frozen);
        let routines = store.list_routines(&admin).unwrap();
        let healthy = routines
            .iter()
            .find(|r| r.name == "custom_healthy")
            .unwrap();
        let broken = routines.iter().find(|r| r.name == "custom_broken").unwrap();
        assert!(healthy.enabled);
        assert!(!broken.enabled);
        assert!(
            broken
                .paused_reason
                .as_deref()
                .is_some_and(|r| r.contains("boom")),
            "unexpected paused_reason: {:?}",
            broken.paused_reason
        );
        let due_after = due_routines(&store, Utc::now(), rome()).unwrap();
        assert_eq!(due_after.len(), 1);
        assert_eq!(due_after[0].name, "custom_healthy");
    }

    /// Push a member over their monthly budget: $2 per model.used row at the
    /// test price (1M input + 1M output tokens at 1 USD/M each).
    fn spend(store: &Store, user_id: &str, usd: f64) {
        store
            .set_model_prices(&[crate::costs::ModelPrice {
                provider: "p".into(),
                model: "m".into(),
                input_per_m: 1.0,
                output_per_m: 1.0,
                cached_per_m: None,
            }])
            .unwrap();
        for _ in 0..(usd / 2.0).round() as i64 {
            store
                .record_audit(
                    user_id,
                    "model.used",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({"provider": "p", "model": "m",
                        "usage": {"prompt_tokens": 1_000_000, "completion_tokens": 1_000_000,
                                  "total_tokens": 2_000_000}})),
                )
                .unwrap();
        }
    }

    #[test]
    fn budget_gate_skips_downgrades_or_runs_per_policy_mode() {
        let store = store();
        let admin = admin(&store);
        let route = crate::budget_policy::FallbackRoute {
            provider: "cheap".into(),
            model: "small".into(),
            account: None,
        };
        let config = json!({"time": "09:00"});
        let critical_config = json!({"time": "09:00", "critical": true});

        // No budget at all: everything runs.
        assert_eq!(
            budget_action_for_routine(&store, &admin, &config).unwrap(),
            RoutineBudgetAction::Run
        );

        // Under budget: everything runs, whatever the mode.
        store
            .set_budget_policy(
                &admin,
                &crate::budget_policy::BudgetPolicyInput {
                    mode: crate::budget_policy::BudgetMode::PauseRoutines,
                    monthly_budget_cents: 1_000,
                    fallback_route: Some(route.clone()),
                },
            )
            .unwrap();
        assert_eq!(
            budget_action_for_routine(&store, &admin, &config).unwrap(),
            RoutineBudgetAction::Run
        );

        // Over budget (spend $12 against a $10 budget):
        spend(&store, &admin, 12.0);

        // pause_routines skips non-critical routines but never critical ones.
        assert_eq!(
            budget_action_for_routine(&store, &admin, &config).unwrap(),
            RoutineBudgetAction::Skip
        );
        assert_eq!(
            budget_action_for_routine(&store, &admin, &critical_config).unwrap(),
            RoutineBudgetAction::Run
        );

        // downgrade_routines runs on the fallback route.
        store
            .set_budget_policy(
                &admin,
                &crate::budget_policy::BudgetPolicyInput {
                    mode: crate::budget_policy::BudgetMode::DowngradeRoutines,
                    monthly_budget_cents: 1_000,
                    fallback_route: Some(route.clone()),
                },
            )
            .unwrap();
        assert_eq!(
            budget_action_for_routine(&store, &admin, &config).unwrap(),
            RoutineBudgetAction::Downgrade(route.clone())
        );

        // alert_only keeps running everything.
        store
            .set_budget_policy(
                &admin,
                &crate::budget_policy::BudgetPolicyInput {
                    mode: crate::budget_policy::BudgetMode::AlertOnly,
                    monthly_budget_cents: 1_000,
                    fallback_route: None,
                },
            )
            .unwrap();
        assert_eq!(
            budget_action_for_routine(&store, &admin, &config).unwrap(),
            RoutineBudgetAction::Run
        );

        // Another member is unaffected by the admin's breaker.
        let member = store
            .create_user("sched-budget-member", "m@example.example", "M")
            .unwrap()
            .id;
        assert_eq!(
            budget_action_for_routine(&store, &member, &config).unwrap(),
            RoutineBudgetAction::Run
        );
    }
}
