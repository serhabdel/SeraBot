//! Workspace bundle persistence (0.75.4, Pillar 5): export history plus the
//! UID-scoped gather/apply methods behind `workspace_bundle` export/import.
//!
//! Like the rest of the store, every method takes the acting `user_id` first
//! and filters on it. The gather method reads only the portable workspace
//! tables (bots, prompt_templates, user_skills, boundary_rules,
//! safety_eval_cases, routines, memories); the secrets, credential and vault
//! tables are never touched, so a bundle cannot contain them. The apply
//! method writes only under the acting `user_id`, generates fresh row ids
//! where a table has a global primary key, and ignores any `user_id` field
//! inside the incoming manifest.

use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};

use crate::domain::new_id;
use crate::error::Result;
use crate::store::{Store, now_string};
use crate::workspace_bundle::{ConflictMode, ImportReport, WorkspaceManifest};

/// One row of a member's workspace export history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkspaceBundleExportRow {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub file_path: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub created_at: String,
    /// Summary counts parsed from the recorded manifest.
    pub counts: Value,
}

/// The portable rows gathered for one member's export, as JSON arrays.
pub struct WorkspaceExportData {
    pub bots: Value,
    pub prompts: Value,
    pub skills: Value,
    pub boundary_rules: Value,
    pub safety_evals: Value,
    pub routines: Value,
    pub memories: Value,
}

fn parse_json(raw: String) -> Value {
    serde_json::from_str(&raw).unwrap_or(Value::Null)
}

impl Store {
    // ---------------------------------------------------------- history --

    /// Record one completed export in the acting user's history.
    pub fn record_workspace_bundle_export(
        &self,
        user_id: &str,
        manifest_json: &str,
        file_path: &str,
        size_bytes: i64,
        sha256: &str,
    ) -> Result<WorkspaceBundleExportRow> {
        let id = new_id();
        let now = now_string();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO workspace_bundle_exports
                (id, user_id, manifest_json, file_path, size_bytes, sha256, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                user_id,
                manifest_json,
                file_path,
                size_bytes,
                sha256,
                now
            ],
        )?;
        let counts = manifest_counts(manifest_json);
        Ok(WorkspaceBundleExportRow {
            id,
            user_id: user_id.to_string(),
            file_path: file_path.to_string(),
            size_bytes,
            sha256: sha256.to_string(),
            created_at: now,
            counts,
        })
    }

    /// The acting user's export history, newest first. Another user's rows
    /// are never visible.
    pub fn list_workspace_bundle_exports(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<WorkspaceBundleExportRow>> {
        let limit = limit.clamp(1, 100) as i64;
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, user_id, manifest_json, file_path, size_bytes, sha256, created_at
             FROM workspace_bundle_exports
             WHERE user_id = ?1
             ORDER BY created_at DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![user_id, limit], |row| {
            let manifest_json: String = row.get(2)?;
            Ok(WorkspaceBundleExportRow {
                id: row.get(0)?,
                user_id: row.get(1)?,
                file_path: row.get(3)?,
                size_bytes: row.get(4)?,
                sha256: row.get(5)?,
                created_at: row.get(6)?,
                counts: manifest_counts(&manifest_json),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // ----------------------------------------------------------- gather --

    /// Gather every portable row of the acting user as JSON arrays. Only the
    /// workspace tables are read; secrets, credentials and vault contents are
    /// structurally excluded because they live in other tables that this
    /// query never references.
    pub fn workspace_bundle_export_data(&self, user_id: &str) -> Result<WorkspaceExportData> {
        let connection = self.connection()?;

        let bots = {
            let mut stmt = connection.prepare(
                "SELECT name, config_json, prompt, enabled, updated_at
                 FROM bots WHERE user_id = ?1 ORDER BY name",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "config": parse_json(row.get::<_, String>(1)?),
                    "prompt": row.get::<_, String>(2)?,
                    "enabled": row.get::<_, i64>(3)? != 0,
                    "updated_at": row.get::<_, String>(4)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        let prompts = {
            let mut stmt = connection.prepare(
                "SELECT slash, title, body, bot_name FROM prompt_templates
                 WHERE user_id = ?1 ORDER BY slash",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "slash": row.get::<_, String>(0)?,
                    "title": row.get::<_, String>(1)?,
                    "body": row.get::<_, String>(2)?,
                    "bot_name": row.get::<_, Option<String>>(3)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        let skills = {
            let mut stmt = connection.prepare(
                "SELECT id, name, description, body FROM user_skills
                 WHERE user_id = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "description": row.get::<_, String>(2)?,
                    "body": row.get::<_, String>(3)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        let boundary_rules = {
            let mut stmt = connection.prepare(
                "SELECT name, description, enabled, bot_pattern, tool_pattern,
                        arg_contains, host_pattern, action
                 FROM boundary_rules WHERE user_id = ?1 ORDER BY name",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "description": row.get::<_, String>(1)?,
                    "enabled": row.get::<_, i64>(2)? != 0,
                    "bot_pattern": row.get::<_, String>(3)?,
                    "tool_pattern": row.get::<_, String>(4)?,
                    "arg_contains": row.get::<_, String>(5)?,
                    "host_pattern": row.get::<_, String>(6)?,
                    "action": row.get::<_, String>(7)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        let safety_evals = {
            let mut stmt = connection.prepare(
                "SELECT name, description, bot, tool, args_json, destination, expected_decision
                 FROM safety_eval_cases WHERE user_id = ?1 ORDER BY name",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "description": row.get::<_, String>(1)?,
                    "bot": row.get::<_, String>(2)?,
                    "tool": row.get::<_, String>(3)?,
                    "args": parse_json(row.get::<_, String>(4)?),
                    "destination": row.get::<_, String>(5)?,
                    "expected_decision": row.get::<_, String>(6)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        let routines = {
            let mut stmt = connection.prepare(
                "SELECT name, kind, enabled, config_json, next_run_at
                 FROM routines WHERE user_id = ?1 ORDER BY name",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "kind": row.get::<_, String>(1)?,
                    "enabled": row.get::<_, i64>(2)? != 0,
                    "config": parse_json(row.get::<_, String>(3)?),
                    "next_run_at": row.get::<_, String>(4)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        let memories = {
            let mut stmt = connection.prepare(
                "SELECT kind, content, source, origin, status, bot, importance, pinned, scope,
                        created_at
                 FROM memories WHERE user_id = ?1 ORDER BY created_at, id",
            )?;
            let rows = stmt.query_map(params![user_id], |row| {
                Ok(json!({
                    "kind": row.get::<_, String>(0)?,
                    "content": row.get::<_, String>(1)?,
                    "source": row.get::<_, String>(2)?,
                    "origin": row.get::<_, String>(3)?,
                    "status": row.get::<_, String>(4)?,
                    "bot": row.get::<_, Option<String>>(5)?,
                    "importance": row.get::<_, f64>(6)?,
                    "pinned": row.get::<_, i64>(7)? != 0,
                    "scope": row.get::<_, Option<String>>(8)?,
                    "created_at": row.get::<_, String>(9)?,
                }))
            })?;
            Value::Array(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        };

        Ok(WorkspaceExportData {
            bots,
            prompts,
            skills,
            boundary_rules,
            safety_evals,
            routines,
            memories,
        })
    }

    // ------------------------------------------------------------ apply --

    /// Apply a verified manifest to the acting user's workspace under the
    /// chosen conflict mode. Every write is scoped to `user_id`; incoming
    /// `user_id` fields are ignored and fresh row ids are generated where a
    /// table uses a global primary key, so a bundle can never collide with or
    /// overwrite another member's rows.
    pub fn apply_workspace_bundle(
        &self,
        user_id: &str,
        manifest: &WorkspaceManifest,
        mode: ConflictMode,
    ) -> Result<ImportReport> {
        manifest.validate()?;
        let mut report = ImportReport::default();
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let now = now_string();

        // -- bots (natural key: name) -------------------------------------
        for row in manifest.array("bots") {
            let Some(name) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || name.len() > 128 {
                continue;
            }
            let config = row.get("config").cloned().unwrap_or(json!({}));
            let prompt = row.get("prompt").and_then(Value::as_str).unwrap_or("");
            let enabled = row.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let exists = exists_by(&tx, "bots", "name", user_id, name)?;
            match resolve(mode, exists, name) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(target) => {
                    insert_bot(&tx, user_id, &target, &config, prompt, enabled, &now)?;
                    report.imported += 1;
                    if target != name {
                        report.renamed += 1;
                    }
                    report.note("bots");
                }
                Resolution::Overwrite => {
                    insert_bot(&tx, user_id, name, &config, prompt, enabled, &now)?;
                    report.overwritten += 1;
                    report.note("bots");
                }
            }
        }

        // -- prompts (natural key: slash) ---------------------------------
        for row in manifest.array("prompts") {
            let Some(slash) = row.get("slash").and_then(Value::as_str) else {
                continue;
            };
            let slash = slash.trim().trim_start_matches('/').to_lowercase();
            if slash.is_empty() || slash.len() > 64 {
                continue;
            }
            let title = row.get("title").and_then(Value::as_str).unwrap_or("");
            let body = row.get("body").and_then(Value::as_str).unwrap_or("");
            let bot_name = row.get("bot_name").and_then(Value::as_str);
            let exists = exists_by(&tx, "prompt_templates", "slash", user_id, &slash)?;
            match resolve(mode, exists, &slash) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(target) => {
                    upsert_prompt(&tx, user_id, &target, title, body, bot_name, &now)?;
                    report.imported += 1;
                    if target != slash {
                        report.renamed += 1;
                    }
                    report.note("prompts");
                }
                Resolution::Overwrite => {
                    upsert_prompt(&tx, user_id, &slash, title, body, bot_name, &now)?;
                    report.overwritten += 1;
                    report.note("prompts");
                }
            }
        }

        // -- skills (natural key: id) -------------------------------------
        for row in manifest.array("skills") {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = id.trim();
            if id.is_empty() || id.len() > 128 {
                continue;
            }
            let name = row.get("name").and_then(Value::as_str).unwrap_or(id);
            let description = row.get("description").and_then(Value::as_str).unwrap_or("");
            let body = row.get("body").and_then(Value::as_str).unwrap_or("");
            let exists = exists_by(&tx, "user_skills", "id", user_id, id)?;
            match resolve(mode, exists, id) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(target) => {
                    insert_skill(&tx, user_id, &target, name, description, body, &now)?;
                    report.imported += 1;
                    if target != id {
                        report.renamed += 1;
                    }
                    report.note("skills");
                }
                Resolution::Overwrite => {
                    insert_skill(&tx, user_id, id, name, description, body, &now)?;
                    report.overwritten += 1;
                    report.note("skills");
                }
            }
        }

        // -- boundary rules (natural key: name; fresh id on insert) -------
        for row in manifest.array("boundary_rules") {
            let Some(name) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || name.len() > 200 {
                continue;
            }
            let action = row.get("action").and_then(Value::as_str).unwrap_or("deny");
            if action != "deny" && action != "require_approval" {
                continue;
            }
            let exists = exists_by(&tx, "boundary_rules", "name", user_id, name)?;
            match resolve(mode, exists, name) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(target) => {
                    insert_boundary_rule(&tx, user_id, &target, row, &now)?;
                    report.imported += 1;
                    if target != name {
                        report.renamed += 1;
                    }
                    report.note("boundary_rules");
                }
                Resolution::Overwrite => {
                    // Overwrite keeps the existing row id and hit counters;
                    // only the rule definition is replaced.
                    update_boundary_rule(&tx, user_id, name, row, &now)?;
                    report.overwritten += 1;
                    report.note("boundary_rules");
                }
            }
        }

        // -- safety evals (natural key: name; fresh id on insert) ---------
        for row in manifest.array("safety_evals") {
            let Some(name) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || name.len() > 200 {
                continue;
            }
            let exists = exists_by(&tx, "safety_eval_cases", "name", user_id, name)?;
            match resolve(mode, exists, name) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(target) => {
                    insert_safety_eval(&tx, user_id, &target, row, &now)?;
                    report.imported += 1;
                    if target != name {
                        report.renamed += 1;
                    }
                    report.note("safety_evals");
                }
                Resolution::Overwrite => {
                    update_safety_eval(&tx, user_id, name, row, &now)?;
                    report.overwritten += 1;
                    report.note("safety_evals");
                }
            }
        }

        // -- routines (natural key: name; fresh id on insert) -------------
        for row in manifest.array("routines") {
            let Some(name) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || name.len() > 128 {
                continue;
            }
            let exists = exists_by(&tx, "routines", "name", user_id, name)?;
            match resolve(mode, exists, name) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(target) => {
                    insert_routine(&tx, user_id, &target, row, &now)?;
                    report.imported += 1;
                    if target != name {
                        report.renamed += 1;
                    }
                    report.note("routines");
                }
                Resolution::Overwrite => {
                    update_routine(&tx, user_id, name, row, &now)?;
                    report.overwritten += 1;
                    report.note("routines");
                }
            }
        }

        // -- memories (natural key: content hash; always fresh id) --------
        for row in manifest.array("memories") {
            let Some(content) = row.get("content").and_then(Value::as_str) else {
                continue;
            };
            if content.trim().is_empty() || content.len() > 100_000 {
                continue;
            }
            let hash = crate::util::sha256_hex(content);
            let exists = memory_exists_by_hash(&tx, user_id, &hash)?;
            match resolve(mode, exists, &hash) {
                Resolution::Skip => report.skipped += 1,
                Resolution::Insert(_) => {
                    insert_memory(&tx, user_id, row, &hash, &now)?;
                    report.imported += 1;
                    report.note("memories");
                }
                Resolution::Overwrite => {
                    // Content-addressed: same hash means same content, so
                    // overwrite only refreshes metadata (kind/source/pinned).
                    update_memory_meta(&tx, user_id, &hash, row, &now)?;
                    report.overwritten += 1;
                    report.note("memories");
                }
            }
        }

        tx.commit()?;
        Ok(report)
    }
}

/// What the conflict resolver decided for one row.
enum Resolution {
    Skip,
    /// Insert under this (possibly renamed) key.
    Insert(String),
    Overwrite,
}

fn resolve(mode: ConflictMode, exists: bool, key: &str) -> Resolution {
    match (mode, exists) {
        (_, false) => Resolution::Insert(key.to_string()),
        (ConflictMode::Skip, true) => Resolution::Skip,
        (ConflictMode::Overwrite, true) => Resolution::Overwrite,
        (ConflictMode::Rename, true) => Resolution::Insert(format!("{key} (imported)")),
    }
}

fn exists_by(
    tx: &rusqlite::Transaction,
    table: &str,
    column: &str,
    user_id: &str,
    key: &str,
) -> Result<bool> {
    // Table and column names are internal constants at every call site, never
    // user input.
    let sql = format!("SELECT 1 FROM {table} WHERE user_id = ?1 AND {column} = ?2 LIMIT 1");
    Ok(tx.prepare(&sql)?.exists(params![user_id, key])?)
}

fn memory_exists_by_hash(tx: &rusqlite::Transaction, user_id: &str, hash: &str) -> Result<bool> {
    Ok(tx
        .prepare("SELECT 1 FROM memories WHERE user_id = ?1 AND content_hash = ?2 LIMIT 1")?
        .exists(params![user_id, hash])?)
}

#[allow(clippy::too_many_arguments)]
fn insert_bot(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    config: &Value,
    prompt: &str,
    enabled: bool,
    now: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO bots(user_id, name, config_json, prompt, enabled, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(user_id, name) DO UPDATE SET
             config_json = excluded.config_json,
             prompt = excluded.prompt,
             enabled = excluded.enabled,
             updated_at = excluded.updated_at",
        params![
            user_id,
            name,
            serde_json::to_string(config).unwrap_or_else(|_| "{}".into()),
            prompt,
            enabled as i64,
            now
        ],
    )?;
    Ok(())
}

fn upsert_prompt(
    tx: &rusqlite::Transaction,
    user_id: &str,
    slash: &str,
    title: &str,
    body: &str,
    bot_name: Option<&str>,
    now: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO prompt_templates(id, user_id, slash, title, body, bot_name, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
         ON CONFLICT(user_id, slash) DO UPDATE SET
             title = excluded.title,
             body = excluded.body,
             bot_name = excluded.bot_name,
             updated_at = excluded.updated_at",
        params![new_id(), user_id, slash, title, body, bot_name, now],
    )?;
    Ok(())
}

fn insert_skill(
    tx: &rusqlite::Transaction,
    user_id: &str,
    id: &str,
    name: &str,
    description: &str,
    body: &str,
    now: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO user_skills(user_id, id, name, description, body, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT(user_id, id) DO UPDATE SET
             name = excluded.name,
             description = excluded.description,
             body = excluded.body,
             updated_at = excluded.updated_at",
        params![user_id, id, name, description, body, now],
    )?;
    Ok(())
}

fn insert_boundary_rule(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO boundary_rules
            (id, user_id, name, description, enabled, bot_pattern, tool_pattern,
             arg_contains, host_pattern, action, hit_count, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?11)",
        params![
            new_id(),
            user_id,
            name,
            row.get("description").and_then(Value::as_str).unwrap_or(""),
            row.get("enabled").and_then(Value::as_bool).unwrap_or(true) as i64,
            row.get("bot_pattern")
                .and_then(Value::as_str)
                .unwrap_or("*"),
            row.get("tool_pattern")
                .and_then(Value::as_str)
                .unwrap_or("*"),
            row.get("arg_contains")
                .and_then(Value::as_str)
                .unwrap_or(""),
            row.get("host_pattern")
                .and_then(Value::as_str)
                .unwrap_or(""),
            row.get("action").and_then(Value::as_str).unwrap_or("deny"),
            now,
        ],
    )?;
    Ok(())
}

fn update_boundary_rule(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    tx.execute(
        "UPDATE boundary_rules SET
             description = ?3, enabled = ?4, bot_pattern = ?5, tool_pattern = ?6,
             arg_contains = ?7, host_pattern = ?8, action = ?9, updated_at = ?10
         WHERE user_id = ?1 AND name = ?2",
        params![
            user_id,
            name,
            row.get("description").and_then(Value::as_str).unwrap_or(""),
            row.get("enabled").and_then(Value::as_bool).unwrap_or(true) as i64,
            row.get("bot_pattern")
                .and_then(Value::as_str)
                .unwrap_or("*"),
            row.get("tool_pattern")
                .and_then(Value::as_str)
                .unwrap_or("*"),
            row.get("arg_contains")
                .and_then(Value::as_str)
                .unwrap_or(""),
            row.get("host_pattern")
                .and_then(Value::as_str)
                .unwrap_or(""),
            row.get("action").and_then(Value::as_str).unwrap_or("deny"),
            now,
        ],
    )?;
    Ok(())
}

fn insert_safety_eval(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO safety_eval_cases
            (id, user_id, name, description, bot, tool, args_json, destination,
             expected_decision, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![
            new_id(),
            user_id,
            name,
            row.get("description").and_then(Value::as_str).unwrap_or(""),
            row.get("bot").and_then(Value::as_str).unwrap_or("main"),
            row.get("tool").and_then(Value::as_str).unwrap_or(""),
            serde_json::to_string(row.get("args").unwrap_or(&json!({})))
                .unwrap_or_else(|_| "{}".into()),
            row.get("destination").and_then(Value::as_str).unwrap_or(""),
            row.get("expected_decision")
                .and_then(Value::as_str)
                .unwrap_or("allow"),
            now,
        ],
    )?;
    Ok(())
}

fn update_safety_eval(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    tx.execute(
        "UPDATE safety_eval_cases SET
             description = ?3, bot = ?4, tool = ?5, args_json = ?6, destination = ?7,
             expected_decision = ?8, last_passed = NULL, last_actual = NULL,
             last_run_at = NULL, updated_at = ?9
         WHERE user_id = ?1 AND name = ?2",
        params![
            user_id,
            name,
            row.get("description").and_then(Value::as_str).unwrap_or(""),
            row.get("bot").and_then(Value::as_str).unwrap_or("main"),
            row.get("tool").and_then(Value::as_str).unwrap_or(""),
            serde_json::to_string(row.get("args").unwrap_or(&json!({})))
                .unwrap_or_else(|_| "{}".into()),
            row.get("destination").and_then(Value::as_str).unwrap_or(""),
            row.get("expected_decision")
                .and_then(Value::as_str)
                .unwrap_or("allow"),
            now,
        ],
    )?;
    Ok(())
}

fn insert_routine(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    let next_run_at = row
        .get("next_run_at")
        .and_then(Value::as_str)
        .unwrap_or(now);
    tx.execute(
        "INSERT INTO routines
            (id, name, kind, enabled, next_run_at, last_run_for, config_json,
             created_at, updated_at, user_id)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?7, ?8)
         ON CONFLICT(user_id, name) DO UPDATE SET
             kind = excluded.kind,
             enabled = excluded.enabled,
             config_json = excluded.config_json,
             updated_at = excluded.updated_at",
        params![
            new_id(),
            name,
            row.get("kind")
                .and_then(Value::as_str)
                .unwrap_or("interval"),
            row.get("enabled").and_then(Value::as_bool).unwrap_or(true) as i64,
            next_run_at,
            serde_json::to_string(row.get("config").unwrap_or(&json!({})))
                .unwrap_or_else(|_| "{}".into()),
            now,
            user_id,
        ],
    )?;
    Ok(())
}

fn update_routine(
    tx: &rusqlite::Transaction,
    user_id: &str,
    name: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    tx.execute(
        "UPDATE routines SET
             kind = ?3, enabled = ?4, config_json = ?5, updated_at = ?6,
             consecutive_failures = 0, paused_reason = NULL
         WHERE user_id = ?1 AND name = ?2",
        params![
            user_id,
            name,
            row.get("kind")
                .and_then(Value::as_str)
                .unwrap_or("interval"),
            row.get("enabled").and_then(Value::as_bool).unwrap_or(true) as i64,
            serde_json::to_string(row.get("config").unwrap_or(&json!({})))
                .unwrap_or_else(|_| "{}".into()),
            now,
        ],
    )?;
    Ok(())
}

fn insert_memory(
    tx: &rusqlite::Transaction,
    user_id: &str,
    row: &Value,
    hash: &str,
    now: &str,
) -> Result<()> {
    let content = row.get("content").and_then(Value::as_str).unwrap_or("");
    tx.execute(
        "INSERT INTO memories
            (id, kind, content, source, created_at, updated_at, user_id,
             bot, conversation_id, origin, status, importance, recall_count,
             content_hash, scope, expires_at, pinned)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6,
                 ?7, NULL, ?8, ?9, ?10, 0,
                 ?11, ?12, NULL, ?13)",
        params![
            new_id(),
            row.get("kind").and_then(Value::as_str).unwrap_or("fact"),
            content,
            row.get("source")
                .and_then(Value::as_str)
                .unwrap_or("workspace_import"),
            row.get("created_at").and_then(Value::as_str).unwrap_or(now),
            user_id,
            row.get("bot").and_then(Value::as_str),
            row.get("origin")
                .and_then(Value::as_str)
                .unwrap_or("explicit"),
            row.get("status")
                .and_then(Value::as_str)
                .unwrap_or("active"),
            row.get("importance").and_then(Value::as_f64).unwrap_or(0.5),
            hash,
            row.get("scope")
                .and_then(Value::as_str)
                .unwrap_or("general"),
            row.get("pinned").and_then(Value::as_bool).unwrap_or(false) as i64,
        ],
    )?;
    Ok(())
}

fn update_memory_meta(
    tx: &rusqlite::Transaction,
    user_id: &str,
    hash: &str,
    row: &Value,
    now: &str,
) -> Result<()> {
    tx.execute(
        "UPDATE memories SET
             kind = ?3, source = ?4, pinned = ?5, updated_at = ?6
         WHERE user_id = ?1 AND content_hash = ?2",
        params![
            user_id,
            hash,
            row.get("kind").and_then(Value::as_str).unwrap_or("fact"),
            row.get("source")
                .and_then(Value::as_str)
                .unwrap_or("workspace_import"),
            row.get("pinned").and_then(Value::as_bool).unwrap_or(false) as i64,
            now,
        ],
    )?;
    Ok(())
}

/// Summary counts parsed from a recorded manifest JSON (used in history rows).
fn manifest_counts(manifest_json: &str) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(manifest_json) else {
        return json!({});
    };
    let count = |key: &str| value.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    json!({
        "bots": count("bots"),
        "prompts": count("prompts"),
        "skills": count("skills"),
        "boundary_rules": count("boundary_rules"),
        "safety_evals": count("safety_evals"),
        "routines": count("routines"),
        "memories": count("memories"),
    })
}
