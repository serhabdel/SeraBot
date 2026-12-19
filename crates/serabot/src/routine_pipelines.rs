//! Bounded Routine Pipelines (0.75.4).
//!
//! Declarative multi-step deterministic sequences (up to [`MAX_PIPELINE_STEPS`]
//! steps) that move recurring work from single-prompt cron triggers to
//! inspectable pipelines: `fetch_source` → `rag_search` / `sql_read` →
//! `extract` → `deliver_brief`.
//!
//! Every step is a pure deterministic function of its typed input and the
//! resumable cursor — no LLM calls, no free-form agent loops. Execution
//! respects the `user_automation_state` emergency freeze and a 3-strike
//! circuit breaker per pipeline. A step failure stops the run safely before
//! any downstream delivery. All outbound effects route through the gateway;
//! the blocklist [`Policy`](crate::policy::Policy) applies to all outgoing
//! text.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{Result, SeraError};
use crate::store::Store;

/// Maximum number of steps in one pipeline.
pub const MAX_PIPELINE_STEPS: usize = 8;
/// Maximum pipelines per user.
pub const MAX_PIPELINES_PER_USER: i64 = 32;
/// Maximum run history rows kept per pipeline.
pub const MAX_RUNS_PER_PIPELINE: i64 = 100;
/// Default per-step timeout in seconds.
pub const DEFAULT_STEP_TIMEOUT_SECS: u64 = 30;
/// Maximum per-step timeout in seconds.
pub const MAX_STEP_TIMEOUT_SECS: u64 = 120;
/// Consecutive failures before the circuit breaker disables a pipeline.
pub const CIRCUIT_BREAKER_THRESHOLD: i64 = 3;
/// Maximum characters kept from any step output in the cursor.
const MAX_CURSOR_TEXT_CHARS: usize = 8_000;

// ---------------------------------------------------------------------------
// Step definitions
// ---------------------------------------------------------------------------

/// One deterministic step in a routine pipeline. Each variant carries its
/// typed input; the step's output is written into the run cursor under the
/// step's index for the next step to consume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineStep {
    /// Fetch a URL through the SSRF-safe fetcher; output is the page text.
    FetchSource {
        url: String,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    /// BM25 search over the acting user's memories; output is matching facts.
    RagSearch {
        query: String,
        #[serde(default)]
        top_k: Option<usize>,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    /// Read-only parameterized query over the acting user's own rows.
    SqlRead {
        /// One of the allowlisted read targets (see [`SQL_READ_TARGETS`]).
        target: String,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    /// Extract structured fields from a previous step's cursor output.
    Extract {
        /// Cursor key of the step whose output to parse (e.g. `"step_0"`).
        from: String,
        /// Regex with one capture group, or a JSON pointer when `from` holds JSON.
        pattern: String,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    /// Assemble the final brief text from cursor outputs. Delivery itself
    /// stays approval-gated through the gateway; this step only produces the
    /// text and records it as the run's result artifact.
    DeliverBrief {
        /// Cursor keys to concatenate, in order (e.g. `["step_0", "step_2"]`).
        sources: Vec<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
}

impl PipelineStep {
    /// The step kind name as stored in JSON.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::FetchSource { .. } => "fetch_source",
            Self::RagSearch { .. } => "rag_search",
            Self::SqlRead { .. } => "sql_read",
            Self::Extract { .. } => "extract",
            Self::DeliverBrief { .. } => "deliver_brief",
        }
    }

    /// Per-step timeout, clamped to [`MAX_STEP_TIMEOUT_SECS`].
    pub fn timeout_secs(&self) -> u64 {
        let raw = match self {
            Self::FetchSource { timeout_secs, .. }
            | Self::RagSearch { timeout_secs, .. }
            | Self::SqlRead { timeout_secs, .. }
            | Self::Extract { timeout_secs, .. }
            | Self::DeliverBrief { timeout_secs, .. } => *timeout_secs,
        };
        raw.unwrap_or(DEFAULT_STEP_TIMEOUT_SECS)
            .clamp(1, MAX_STEP_TIMEOUT_SECS)
    }
}

/// Read-only targets allowed for `sql_read` steps. Each maps to a fixed,
/// parameterized, UID-scoped query — never arbitrary SQL.
pub const SQL_READ_TARGETS: &[&str] = &["memories", "tasks", "documents", "routines"];

// ---------------------------------------------------------------------------
// Pipeline + run records
// ---------------------------------------------------------------------------

/// A user-owned bounded routine pipeline (`routine_pipelines` row).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoutinePipeline {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<PipelineStep>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Payload accepted when creating or updating a [`RoutinePipeline`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipelineInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<PipelineStep>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// One execution of a [`RoutinePipeline`] (`routine_pipeline_runs` row).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipelineRun {
    pub id: String,
    pub user_id: String,
    pub pipeline_id: String,
    /// `pending` | `running` | `completed` | `failed`.
    pub status: String,
    pub current_step: usize,
    /// Resumable cursor: per-step outputs keyed `step_{index}` plus metadata.
    pub cursor: Value,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error: Option<String>,
}

/// Per-step log entry recorded in the run cursor under `steps`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepLog {
    pub index: usize,
    pub kind: String,
    pub status: String,
    /// `ok`, `failed`, or `skipped`.
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error: Option<String>,
    /// Truncated output preview (blocklist-checked).
    pub output_preview: Option<String>,
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Validate and normalize a [`PipelineInput`].
pub fn validate_pipeline_input(input: &PipelineInput) -> Result<(String, String, Vec<PipelineStep>, bool)> {
    let name = input.name.trim().to_owned();
    if name.is_empty() {
        return Err(SeraError::Validation("pipeline name is required".into()));
    }
    if name.chars().count() > 120 {
        return Err(SeraError::Validation("pipeline name is too long".into()));
    }
    if name.chars().any(char::is_control) {
        return Err(SeraError::Validation(
            "pipeline name must not contain control characters".into(),
        ));
    }
    let description = input
        .description
        .trim()
        .chars()
        .take(500)
        .collect::<String>();
    if input.steps.is_empty() {
        return Err(SeraError::Validation(
            "pipeline needs at least one step".into(),
        ));
    }
    if input.steps.len() > MAX_PIPELINE_STEPS {
        return Err(SeraError::Validation(format!(
            "pipeline supports at most {MAX_PIPELINE_STEPS} steps"
        )));
    }
    for (index, step) in input.steps.iter().enumerate() {
        validate_step(step, index)?;
    }
    Ok((name, description, input.steps.clone(), input.enabled))
}

fn validate_step(step: &PipelineStep, index: usize) -> Result<()> {
    match step {
        PipelineStep::FetchSource { url, .. } => {
            let url = url.trim();
            if url.is_empty() {
                return Err(SeraError::Validation(format!(
                    "step {index}: fetch_source url is required"
                )));
            }
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err(SeraError::Validation(format!(
                    "step {index}: fetch_source url must be http(s)"
                )));
            }
        }
        PipelineStep::RagSearch { query, top_k, .. } => {
            if query.trim().is_empty() {
                return Err(SeraError::Validation(format!(
                    "step {index}: rag_search query is required"
                )));
            }
            if top_k.is_some_and(|k| k == 0 || k > 20) {
                return Err(SeraError::Validation(format!(
                    "step {index}: rag_search top_k must be 1..=20"
                )));
            }
        }
        PipelineStep::SqlRead { target, limit, .. } => {
            if !SQL_READ_TARGETS.contains(&target.trim()) {
                return Err(SeraError::Validation(format!(
                    "step {index}: sql_read target must be one of {SQL_READ_TARGETS:?}"
                )));
            }
            if limit.is_some_and(|l| l == 0 || l > 200) {
                return Err(SeraError::Validation(format!(
                    "step {index}: sql_read limit must be 1..=200"
                )));
            }
        }
        PipelineStep::Extract { from, pattern, .. } => {
            if from.trim().is_empty() || pattern.trim().is_empty() {
                return Err(SeraError::Validation(format!(
                    "step {index}: extract needs both `from` and `pattern`"
                )));
            }
        }
        PipelineStep::DeliverBrief { sources, .. } => {
            if sources.is_empty() {
                return Err(SeraError::Validation(format!(
                    "step {index}: deliver_brief needs at least one source"
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

/// Outcome of executing one pipeline run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PipelineRunOutcome {
    pub run: PipelineRun,
    pub steps: Vec<StepLog>,
}

/// Check whether automation is frozen for `user_id`; pipeline runs are
/// blocked while the emergency freeze is active.
pub fn ensure_not_frozen(store: &Store, user_id: &str) -> Result<()> {
    let state = store.get_automation_state(user_id)?;
    if state.frozen {
        return Err(SeraError::Validation(format!(
            "automation is frozen{}",
            state
                .freeze_reason
                .as_deref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default()
        )));
    }
    Ok(())
}

/// Consecutive-failure circuit breaker key for one pipeline.
fn circuit_key(pipeline_id: &str) -> String {
    format!("pipeline.failures.{pipeline_id}")
}

/// Current consecutive failure count for a pipeline.
pub fn consecutive_failures(store: &Store, pipeline_id: &str) -> Result<i64> {
    Ok(store
        .kv_get(&circuit_key(pipeline_id))?
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0))
}

/// Record a pipeline failure; at [`CIRCUIT_BREAKER_THRESHOLD`] consecutive
/// failures the pipeline is disabled (3-strike circuit breaker).
fn record_failure(store: &Store, user_id: &str, pipeline_id: &str) -> Result<()> {
    let failures = consecutive_failures(store, pipeline_id)? + 1;
    store.kv_set(&circuit_key(pipeline_id), &failures.to_string())?;
    if failures >= CIRCUIT_BREAKER_THRESHOLD {
        store.set_pipeline_enabled(user_id, pipeline_id, false)?;
        store.record_audit(
            user_id,
            "pipeline.circuit_open",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({
                "pipeline_id": pipeline_id,
                "consecutive_failures": failures,
            })),
        )?;
    }
    Ok(())
}

/// Clear the circuit breaker on success.
fn record_success(store: &Store, pipeline_id: &str) -> Result<()> {
    store.kv_set(&circuit_key(pipeline_id), "0")?;
    Ok(())
}

/// Execute one pipeline run for `user_id`, starting at `start_from_step`
/// (0 for a fresh run, or the failed step index to re-run from there).
///
/// Steps run sequentially and deterministically. Each step's output is
/// written to the resumable cursor before the next step begins, so an
/// interrupted run resumes without repeating completed steps. A step failure
/// marks the run `failed` and stops before any downstream delivery.
pub async fn execute_pipeline(
    store: &Store,
    user_id: &str,
    pipeline_id: &str,
    start_from_step: usize,
    fetcher: Option<&crate::fetch::SafeFetcher>,
    policy: &crate::policy::Policy,
) -> Result<PipelineRunOutcome> {
    ensure_not_frozen(store, user_id)?;

    let pipeline = store
        .get_pipeline(user_id, pipeline_id)?
        .ok_or_else(|| SeraError::NotFound(format!("pipeline {pipeline_id}")))?;
    if !pipeline.enabled {
        return Err(SeraError::Validation(format!(
            "pipeline '{}' is disabled{}",
            pipeline.name,
            if consecutive_failures(store, pipeline_id)? >= CIRCUIT_BREAKER_THRESHOLD {
                " (circuit breaker open)"
            } else {
                ""
            }
        )));
    }

    let start = start_from_step.min(pipeline.steps.len());
    let now = crate::store::now_string();

    // Resume an existing failed run when re-running from a failed step,
    // otherwise create a fresh run row.
    let (run_id, mut cursor, mut step_logs) = if start > 0 {
        let existing = store
            .list_runs(user_id, pipeline_id, 1)?
            .into_iter()
            .next()
            .filter(|r| r.status == "failed");
        match existing {
            Some(run) => {
                let cursor = run.cursor.clone();
                let logs = cursor
                    .get("steps")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value::<StepLog>(v.clone()).ok())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                store.update_run_status(user_id, &run.id, "running", start, None, None)?;
                (run.id, cursor, logs)
            }
            None => {
                let run = store.create_run(user_id, pipeline_id)?;
                store.update_run_status(user_id, &run.id, "running", start, Some(&now), None)?;
                (run.id, json!({"steps": []}), Vec::new())
            }
        }
    } else {
        let run = store.create_run(user_id, pipeline_id)?;
        store.update_run_status(user_id, &run.id, "running", 0, Some(&now), None)?;
        (run.id, json!({"steps": []}), Vec::new())
    };

    let mut failed: Option<(usize, String)> = None;

    for (index, step) in pipeline.steps.iter().enumerate().skip(start) {
        let step_started = crate::store::now_string();
        let timeout = Duration::from_secs(step.timeout_secs());
        let input_preview = serde_json::to_string(step).unwrap_or_default();

        let result = tokio::time::timeout(
            timeout,
            execute_step(store, user_id, step, index, &cursor, fetcher, policy),
        )
        .await;

        let (status, output, error) = match result {
            Ok(Ok(output)) => ("ok", Some(output), None),
            Ok(Err(error)) => ("failed", None, Some(error.to_string())),
            Err(_) => (
                "failed",
                None,
                Some(format!("step timed out after {}s", timeout.as_secs())),
            ),
        };

        let finished = crate::store::now_string();
        let output_preview = output.as_ref().map(|out| {
            let raw = truncate_output(out);
            if policy.is_allowed(&raw) {
                raw
            } else {
                "[withheld by policy]".to_owned()
            }
        });

        let log = StepLog {
            index,
            kind: step.kind().to_owned(),
            status: status.to_owned(),
            started_at: step_started,
            finished_at: Some(finished),
            error: error.clone(),
            output_preview,
        };

        // Write the step output into the cursor for downstream steps.
        if let Some(out) = &output {
            cursor[format!("step_{index}")] = out.clone();
        }
        step_logs.push(log.clone());
        cursor["steps"] = serde_json::to_value(&step_logs)?;
        cursor["last_input_preview"] = Value::String(truncate_chars(&input_preview, 200));

        store.update_run_cursor(user_id, &run_id, index + 1, &cursor)?;

        if status == "failed" {
            failed = Some((index, error.unwrap_or_else(|| "unknown error".into())));
            break;
        }
    }

    let finished = crate::store::now_string();
    let run = match failed {
        Some((index, error)) => {
            record_failure(store, user_id, pipeline_id)?;
            store.update_run_status(
                user_id,
                &run_id,
                "failed",
                index,
                None,
                Some(&finished),
            )?;
            store.set_run_error(user_id, &run_id, &error)?;
            store.record_audit(
                user_id,
                "pipeline.run_failed",
                None,
                None,
                None,
                None,
                None,
                Some(&json!({
                    "pipeline_id": pipeline_id,
                    "run_id": run_id,
                    "failed_step": index,
                    "error": truncate_chars(&error, 300),
                })),
            )?;
            store.get_run(user_id, &run_id)?
                .ok_or_else(|| SeraError::Internal("run disappeared".into()))?
        }
        None => {
            record_success(store, pipeline_id)?;
            store.update_run_status(
                user_id,
                &run_id,
                "completed",
                pipeline.steps.len(),
                None,
                Some(&finished),
            )?;
            store.record_audit(
                user_id,
                "pipeline.run_completed",
                None,
                None,
                None,
                None,
                None,
                Some(&json!({
                    "pipeline_id": pipeline_id,
                    "run_id": run_id,
                    "steps": pipeline.steps.len(),
                })),
            )?;
            store.get_run(user_id, &run_id)?
                .ok_or_else(|| SeraError::Internal("run disappeared".into()))?
        }
    };

    Ok(PipelineRunOutcome {
        run,
        steps: step_logs,
    })
}

/// Execute one deterministic step. Returns the output value to store in the
/// cursor under `step_{index}`.
async fn execute_step(
    store: &Store,
    user_id: &str,
    step: &PipelineStep,
    index: usize,
    cursor: &Value,
    fetcher: Option<&crate::fetch::SafeFetcher>,
    policy: &crate::policy::Policy,
) -> Result<Value> {
    match step {
        PipelineStep::FetchSource { url, .. } => {
            let fetcher = fetcher.ok_or_else(|| {
                SeraError::Config("no fetcher configured for fetch_source steps".into())
            })?;
            if !policy.is_allowed(url) {
                return Err(SeraError::Validation(
                    "fetch_source url blocked by content policy".into(),
                ));
            }
            let page = fetcher.fetch(url).await?;
            let text = clean_text(&page.body, MAX_CURSOR_TEXT_CHARS);
            Ok(json!({
                "url": page.final_url,
                "status": page.status,
                "text": text,
            }))
        }
        PipelineStep::RagSearch { query, top_k, .. } => {
            if !policy.is_allowed(query) {
                return Err(SeraError::Validation(
                    "rag_search query blocked by content policy".into(),
                ));
            }
            let k = top_k.unwrap_or(5).clamp(1, 20);
            let filter = crate::memory::MemoryFilter::default();
            let hits = crate::memory::search(store, user_id, query, &filter, k)?;
            let facts: Vec<Value> = hits
                .iter()
                .map(|r| {
                    json!({
                        "id": r.memory.id,
                        "content": truncate_chars(&r.memory.content, 500),
                        "kind": r.memory.kind,
                    })
                })
                .collect();
            Ok(json!({ "query": query, "facts": facts }))
        }
        PipelineStep::SqlRead { target, limit, .. } => {
            let limit = limit.unwrap_or(20).clamp(1, 200);
            let rows = read_target(store, user_id, target.trim(), limit)?;
            Ok(json!({ "target": target, "rows": rows }))
        }
        PipelineStep::Extract { from, pattern, .. } => {
            let source = cursor
                .get(from.trim())
                .cloned()
                .ok_or_else(|| {
                    SeraError::Validation(format!(
                        "step {index}: cursor key '{from}' not found (did an earlier step fail?)"
                    ))
                })?;
            let extracted = extract_from(&source, pattern.trim())?;
            Ok(json!({ "from": from, "pattern": pattern, "value": extracted }))
        }
        PipelineStep::DeliverBrief {
            sources, title, ..
        } => {
            let mut parts = Vec::new();
            for key in sources {
                let value = cursor.get(key.trim()).ok_or_else(|| {
                    SeraError::Validation(format!(
                        "step {index}: cursor key '{key}' not found (did an earlier step fail?)"
                    ))
                })?;
                parts.push(render_cursor_value(value));
            }
            let body = parts.join("\n\n");
            if !policy.is_allowed(&body) {
                return Err(SeraError::Validation(
                    "deliver_brief output blocked by content policy".into(),
                ));
            }
            let title = title.clone().unwrap_or_else(|| "Pipeline brief".to_owned());
            Ok(json!({
                "title": title,
                "body": truncate_chars(&body, MAX_CURSOR_TEXT_CHARS),
                "delivered": false,
                "note": "delivery remains approval-gated through the gateway",
            }))
        }
    }
}

/// Read one allowlisted UID-scoped target. Every query is fixed and
/// parameterized — `target` selects among constants, never arbitrary SQL.
fn read_target(store: &Store, user_id: &str, target: &str, limit: usize) -> Result<Vec<Value>> {
    let connection = store.connection()?;
    match target {
        "memories" => {
            let mut stmt = connection.prepare(
                "SELECT id, kind, content, created_at FROM memories
                 WHERE user_id = ?1 AND status = 'active'
                 ORDER BY created_at DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![user_id, limit as i64], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "kind": row.get::<_, String>(1)?,
                    "content": truncate_chars(&row.get::<_, String>(2)?, 300),
                    "created_at": row.get::<_, String>(3)?,
                }))
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        "tasks" => {
            let mut stmt = connection.prepare(
                "SELECT id, kind, status, priority, created_at FROM tasks
                 WHERE user_id = ?1
                 ORDER BY created_at DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![user_id, limit as i64], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "kind": row.get::<_, String>(1)?,
                    "status": row.get::<_, String>(2)?,
                    "priority": row.get::<_, i64>(3)?,
                    "created_at": row.get::<_, String>(4)?,
                }))
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        "documents" => {
            let mut stmt = connection.prepare(
                "SELECT id, title, mime, status, created_at FROM documents
                 WHERE user_id = ?1
                 ORDER BY created_at DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![user_id, limit as i64], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "title": row.get::<_, String>(1)?,
                    "mime": row.get::<_, String>(2)?,
                    "status": row.get::<_, String>(3)?,
                    "created_at": row.get::<_, String>(4)?,
                }))
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        "routines" => {
            let mut stmt = connection.prepare(
                "SELECT id, name, kind, enabled, next_run_at FROM routines
                 WHERE user_id = ?1
                 ORDER BY name ASC LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![user_id, limit as i64], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "kind": row.get::<_, String>(2)?,
                    "enabled": row.get::<_, i64>(3)? != 0,
                    "next_run_at": row.get::<_, Option<String>>(4)?,
                }))
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        other => Err(SeraError::Validation(format!(
            "sql_read target '{other}' is not allowlisted"
        ))),
    }
}

/// Extract a value from a cursor entry: JSON pointer when the source is a
/// JSON object/array, otherwise a regex with one capture group over the
/// string rendering.
fn extract_from(source: &Value, pattern: &str) -> Result<Value> {
    if let Some(pointer) = pattern.strip_prefix('/') {
        let pointer = format!("/{pointer}");
        return source
            .pointer(&pointer)
            .cloned()
            .ok_or_else(|| SeraError::Validation(format!("JSON pointer '{pattern}' not found")));
    }
    let text = render_cursor_value(source);
    let regex = regex::Regex::new(pattern)
        .map_err(|e| SeraError::Validation(format!("invalid extract pattern: {e}")))?;
    let captures = regex
        .captures(&text)
        .ok_or_else(|| SeraError::Validation("extract pattern did not match".into()))?;
    let value = captures
        .get(1)
        .or_else(|| captures.get(0))
        .map(|m| m.as_str().to_owned())
        .unwrap_or_default();
    Ok(Value::String(truncate_chars(&value, 2_000)))
}

/// Render a cursor value as plain text for extraction / brief assembly.
fn render_cursor_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                text.to_owned()
            } else if let Some(body) = map.get("body").and_then(Value::as_str) {
                body.to_owned()
            } else if let Some(facts) = map.get("facts").and_then(Value::as_array) {
                facts
                    .iter()
                    .filter_map(|f| f.get("content").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else if let Some(rows) = map.get("rows").and_then(Value::as_array) {
                rows.iter()
                    .map(|r| r.to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                value.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn truncate_output(value: &Value) -> String {
    truncate_chars(&render_cursor_value(value), 300)
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn clean_text(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

// ---------------------------------------------------------------------------
// Artifact lineage + diff
// ---------------------------------------------------------------------------

/// Record artifact lineage: link a produced artifact to its parent hash and
/// the pipeline run that produced it (`0.75.4`).
pub fn record_artifact_lineage(
    store: &Store,
    user_id: &str,
    hash: &str,
    conversation_id: &str,
    parent_hash: Option<&str>,
    produced_by_run_id: Option<&str>,
) -> Result<()> {
    let connection = store.connection()?;
    connection.execute(
        "UPDATE conversation_artifacts
         SET parent_hash = ?4, produced_by_run_id = ?5
         WHERE user_id = ?1 AND hash = ?2 AND conversation_id = ?3",
        rusqlite::params![user_id, hash, conversation_id, parent_hash, produced_by_run_id],
    )?;
    Ok(())
}

/// Lineage info for one artifact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtifactLineage {
    pub hash: String,
    pub parent_hash: Option<String>,
    pub produced_by_run_id: Option<String>,
}

/// Fetch the lineage columns for one UID-scoped artifact.
pub fn get_artifact_lineage(
    store: &Store,
    user_id: &str,
    hash: &str,
) -> Result<Option<ArtifactLineage>> {
    let connection = store.connection()?;
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row(
            "SELECT hash, parent_hash, produced_by_run_id
             FROM conversation_artifacts
             WHERE user_id = ?1 AND hash = ?2
             LIMIT 1",
            rusqlite::params![user_id, hash],
            |row| {
                Ok(ArtifactLineage {
                    hash: row.get(0)?,
                    parent_hash: row.get(1)?,
                    produced_by_run_id: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Compute a simple line-based diff between two text payloads.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ArtifactDiff {
    pub from_hash: String,
    pub to_hash: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: usize,
}

/// Diff two text/markdown payloads line by line.
pub fn diff_texts(from_hash: &str, from: &str, to_hash: &str, to: &str) -> ArtifactDiff {
    let from_lines: HashMap<&str, usize> = {
        let mut map = HashMap::new();
        for line in from.lines() {
            *map.entry(line).or_insert(0) += 1;
        }
        map
    };
    let to_lines: HashMap<&str, usize> = {
        let mut map = HashMap::new();
        for line in to.lines() {
            *map.entry(line).or_insert(0) += 1;
        }
        map
    };

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut unchanged = 0usize;

    for (line, count) in &to_lines {
        let from_count = from_lines.get(line).copied().unwrap_or(0);
        if *count > from_count {
            for _ in 0..(*count - from_count) {
                added.push((*line).to_owned());
            }
        } else {
            unchanged += (*count).min(from_count);
        }
    }
    for (line, count) in &from_lines {
        let to_count = to_lines.get(line).copied().unwrap_or(0);
        if *count > to_count {
            for _ in 0..(*count - to_count) {
                removed.push((*line).to_owned());
            }
        }
    }

    ArtifactDiff {
        from_hash: from_hash.to_owned(),
        to_hash: to_hash.to_owned(),
        added,
        removed,
        unchanged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_empty_and_oversized_pipelines() {
        let empty = PipelineInput {
            name: "x".into(),
            description: String::new(),
            steps: vec![],
            enabled: true,
        };
        assert!(validate_pipeline_input(&empty).is_err());

        let too_many = PipelineInput {
            name: "x".into(),
            description: String::new(),
            steps: (0..9)
                .map(|_| PipelineStep::RagSearch {
                    query: "q".into(),
                    top_k: None,
                    timeout_secs: None,
                })
                .collect(),
            enabled: true,
        };
        assert!(validate_pipeline_input(&too_many).is_err());
    }

    #[test]
    fn validate_rejects_bad_step_inputs() {
        let bad_url = PipelineInput {
            name: "p".into(),
            description: String::new(),
            steps: vec![PipelineStep::FetchSource {
                url: "ftp://evil".into(),
                timeout_secs: None,
            }],
            enabled: true,
        };
        assert!(validate_pipeline_input(&bad_url).is_err());

        let bad_target = PipelineInput {
            name: "p".into(),
            description: String::new(),
            steps: vec![PipelineStep::SqlRead {
                target: "users; DROP TABLE users".into(),
                limit: None,
                timeout_secs: None,
            }],
            enabled: true,
        };
        assert!(validate_pipeline_input(&bad_target).is_err());
    }

    #[test]
    fn step_timeout_is_clamped() {
        let step = PipelineStep::RagSearch {
            query: "q".into(),
            top_k: None,
            timeout_secs: Some(9_999),
        };
        assert_eq!(step.timeout_secs(), MAX_STEP_TIMEOUT_SECS);
        let step = PipelineStep::RagSearch {
            query: "q".into(),
            top_k: None,
            timeout_secs: None,
        };
        assert_eq!(step.timeout_secs(), DEFAULT_STEP_TIMEOUT_SECS);
    }

    #[test]
    fn diff_detects_added_and_removed_lines() {
        let diff = diff_texts("a", "line1\nline2\nline3", "b", "line1\nline2\nline4");
        assert_eq!(diff.added, vec!["line4"]);
        assert_eq!(diff.removed, vec!["line3"]);
        assert_eq!(diff.unchanged, 2);
    }

    #[test]
    fn extract_supports_json_pointer_and_regex() {
        let source = json!({"text": "hello world", "nested": {"value": 42}});
        let v = extract_from(&source, "/nested/value").unwrap();
        assert_eq!(v, json!(42));
        let v = extract_from(&source, r"hello (\w+)").unwrap();
        assert_eq!(v, json!("world"));
    }
}
