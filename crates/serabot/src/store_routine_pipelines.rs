//! Routine pipeline persistence (0.75.4): UID-scoped CRUD for
//! `routine_pipelines` and run recording for `routine_pipeline_runs`.
//!
//! Like the rest of the store, every method takes the acting `user_id` first
//! and filters on it. See `store_mail.rs` for the pattern.

use rusqlite::{OptionalExtension, params};

use crate::domain::new_id;
use crate::error::{Result, SeraError};
use crate::routine_pipelines::{
    MAX_PIPELINES_PER_USER, MAX_RUNS_PER_PIPELINE, PipelineInput, PipelineRun, RoutinePipeline,
    validate_pipeline_input,
};
use crate::store::{Store, now_string};

const PIPELINE_COLUMNS: &str =
    "id, user_id, name, description, steps_json, enabled, created_at, updated_at";
const RUN_COLUMNS: &str =
    "id, user_id, pipeline_id, status, current_step, cursor_json, started_at, finished_at, error";

fn pipeline_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutinePipeline> {
    let steps_json: String = row.get(4)?;
    let steps = serde_json::from_str(&steps_json).unwrap_or_default();
    Ok(RoutinePipeline {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        steps,
        enabled: row.get::<_, i64>(5)? != 0,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PipelineRun> {
    let cursor_json: String = row.get(5)?;
    let cursor = serde_json::from_str(&cursor_json).unwrap_or(serde_json::Value::Null);
    Ok(PipelineRun {
        id: row.get(0)?,
        user_id: row.get(1)?,
        pipeline_id: row.get(2)?,
        status: row.get(3)?,
        current_step: row.get::<_, i64>(4)? as usize,
        cursor,
        started_at: row.get(6)?,
        finished_at: row.get(7)?,
        error: row.get(8)?,
    })
}

impl Store {
    // ------------------------------------------------------------ pipelines --

    /// List the acting user's pipelines, most recently updated first.
    pub fn list_pipelines(&self, user_id: &str) -> Result<Vec<RoutinePipeline>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {PIPELINE_COLUMNS} FROM routine_pipelines
             WHERE user_id = ?1
             ORDER BY updated_at DESC, id ASC"
        ))?;
        let rows = stmt.query_map(params![user_id], pipeline_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// One pipeline belonging to `user_id`, or `None` when absent/foreign.
    pub fn get_pipeline(&self, user_id: &str, id: &str) -> Result<Option<RoutinePipeline>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                &format!(
                    "SELECT {PIPELINE_COLUMNS} FROM routine_pipelines
                     WHERE user_id = ?1 AND id = ?2"
                ),
                params![user_id, id],
                pipeline_from_row,
            )
            .optional()?)
    }

    /// Create one UID-scoped pipeline.
    pub fn create_pipeline(&self, user_id: &str, input: &PipelineInput) -> Result<RoutinePipeline> {
        let (name, description, steps, enabled) = validate_pipeline_input(input)?;
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM routine_pipelines WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        if count >= MAX_PIPELINES_PER_USER {
            return Err(SeraError::Validation(format!(
                "maximum of {MAX_PIPELINES_PER_USER} pipelines reached"
            )));
        }
        let id = new_id();
        let now = now_string();
        let steps_json = serde_json::to_string(&steps)?;
        connection.execute(
            "INSERT INTO routine_pipelines(
                id, user_id, name, description, steps_json, enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                id,
                user_id,
                name,
                description,
                steps_json,
                enabled as i64,
                now
            ],
        )?;
        drop(connection);
        self.get_pipeline(user_id, &id)?
            .ok_or_else(|| SeraError::Internal("pipeline disappeared".into()))
    }

    /// Update one UID-scoped pipeline.
    pub fn update_pipeline(
        &self,
        user_id: &str,
        id: &str,
        input: &PipelineInput,
    ) -> Result<RoutinePipeline> {
        let (name, description, steps, enabled) = validate_pipeline_input(input)?;
        let connection = self.connection()?;
        let now = now_string();
        let steps_json = serde_json::to_string(&steps)?;
        let affected = connection.execute(
            "UPDATE routine_pipelines
             SET name = ?3, description = ?4, steps_json = ?5, enabled = ?6, updated_at = ?7
             WHERE user_id = ?1 AND id = ?2",
            params![
                user_id,
                id,
                name,
                description,
                steps_json,
                enabled as i64,
                now
            ],
        )?;
        if affected == 0 {
            return Err(SeraError::NotFound(format!("pipeline {id}")));
        }
        drop(connection);
        self.get_pipeline(user_id, id)?
            .ok_or_else(|| SeraError::Internal("pipeline disappeared".into()))
    }

    /// Delete one UID-scoped pipeline and its run history. Returns `false`
    /// when missing or foreign.
    pub fn delete_pipeline(&self, user_id: &str, id: &str) -> Result<bool> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        tx.execute(
            "DELETE FROM routine_pipeline_runs WHERE user_id = ?1 AND pipeline_id = ?2",
            params![user_id, id],
        )?;
        let affected = tx.execute(
            "DELETE FROM routine_pipelines WHERE user_id = ?1 AND id = ?2",
            params![user_id, id],
        )?;
        tx.commit()?;
        Ok(affected > 0)
    }

    /// Enable or disable one UID-scoped pipeline (used by the circuit breaker).
    pub fn set_pipeline_enabled(&self, user_id: &str, id: &str, enabled: bool) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE routine_pipelines SET enabled = ?3, updated_at = ?4
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, enabled as i64, now_string()],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- runs --

    /// Create a new `pending` run row for a pipeline.
    pub fn create_run(&self, user_id: &str, pipeline_id: &str) -> Result<PipelineRun> {
        let connection = self.connection()?;
        // Prune old run history beyond the per-pipeline cap.
        connection.execute(
            "DELETE FROM routine_pipeline_runs
             WHERE user_id = ?1 AND pipeline_id = ?2
               AND id NOT IN (
                   SELECT id FROM routine_pipeline_runs
                   WHERE user_id = ?1 AND pipeline_id = ?2
                   ORDER BY rowid DESC LIMIT ?3
               )",
            params![user_id, pipeline_id, MAX_RUNS_PER_PIPELINE],
        )?;
        let id = new_id();
        connection.execute(
            "INSERT INTO routine_pipeline_runs(
                id, user_id, pipeline_id, status, current_step, cursor_json
             ) VALUES (?1, ?2, ?3, 'pending', 0, '{}')",
            params![id, user_id, pipeline_id],
        )?;
        drop(connection);
        self.get_run(user_id, &id)?
            .ok_or_else(|| SeraError::Internal("run disappeared".into()))
    }

    /// One run belonging to `user_id`, or `None` when absent/foreign.
    pub fn get_run(&self, user_id: &str, id: &str) -> Result<Option<PipelineRun>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM routine_pipeline_runs
                     WHERE user_id = ?1 AND id = ?2"
                ),
                params![user_id, id],
                run_from_row,
            )
            .optional()?)
    }

    /// List run history for one UID-scoped pipeline, newest first.
    pub fn list_runs(
        &self,
        user_id: &str,
        pipeline_id: &str,
        limit: usize,
    ) -> Result<Vec<PipelineRun>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM routine_pipeline_runs
             WHERE user_id = ?1 AND pipeline_id = ?2
             ORDER BY rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![user_id, pipeline_id, limit as i64], run_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Update a run's status, current step, and optional timestamps.
    pub fn update_run_status(
        &self,
        user_id: &str,
        id: &str,
        status: &str,
        current_step: usize,
        started_at: Option<&str>,
        finished_at: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE routine_pipeline_runs
             SET status = ?3, current_step = ?4,
                 started_at = COALESCE(?5, started_at),
                 finished_at = COALESCE(?6, finished_at)
             WHERE user_id = ?1 AND id = ?2",
            params![
                user_id,
                id,
                status,
                current_step as i64,
                started_at,
                finished_at
            ],
        )?;
        Ok(())
    }

    /// Persist the resumable cursor and current step mid-run.
    pub fn update_run_cursor(
        &self,
        user_id: &str,
        id: &str,
        current_step: usize,
        cursor: &serde_json::Value,
    ) -> Result<()> {
        let connection = self.connection()?;
        let cursor_json = serde_json::to_string(cursor)?;
        connection.execute(
            "UPDATE routine_pipeline_runs
             SET current_step = ?3, cursor_json = ?4
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, current_step as i64, cursor_json],
        )?;
        Ok(())
    }

    /// Record the error message on a failed run.
    pub fn set_run_error(&self, user_id: &str, id: &str, error: &str) -> Result<()> {
        let connection = self.connection()?;
        let truncated: String = error.chars().take(2_000).collect();
        connection.execute(
            "UPDATE routine_pipeline_runs SET error = ?3
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, truncated],
        )?;
        Ok(())
    }
}
