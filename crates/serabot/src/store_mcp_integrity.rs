//! MCP tool-schema integrity persistence added in 0.75.6 (Pillar 4).
//!
//! Every method that touches a user's rows takes the acting `user_id` first
//! and filters on it, like the rest of the store. Pins record the SHA-256 of
//! a remote MCP tool's schema as first seen (`schema_sha256`) and as last seen
//! (`last_schema_sha256`), plus the schema bodies themselves so the clients
//! can render a diff. A hash mismatch means the server changed the schema
//! between calls and the member must accept or block before further use.

use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::domain::new_id;
use crate::error::Result;
use crate::store::Store;

/// One pinned MCP tool schema.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SchemaPinRow {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub server_url: String,
    pub tool_name: String,
    /// SHA-256 of the schema the member pinned (accepted as correct).
    pub schema_sha256: String,
    /// The pinned schema body, as canonical JSON text.
    pub schema_json: String,
    pub pinned_at: String,
    pub last_seen_at: String,
    /// SHA-256 of the schema the server most recently advertised.
    pub last_schema_sha256: String,
    /// The most recently seen schema body, as canonical JSON text.
    pub last_schema_json: String,
    /// `pinned`, `changed`, `blocked` or `removed`.
    pub status: String,
}

const PIN_COLUMNS: &str = "id, user_id, server_url, tool_name, schema_sha256, schema_json, pinned_at, last_seen_at, last_schema_sha256, last_schema_json, status";

fn pin_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SchemaPinRow> {
    Ok(SchemaPinRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        server_url: row.get(2)?,
        tool_name: row.get(3)?,
        schema_sha256: row.get(4)?,
        schema_json: row.get(5)?,
        pinned_at: row.get(6)?,
        last_seen_at: row.get(7)?,
        last_schema_sha256: row.get(8)?,
        last_schema_json: row.get(9)?,
        status: row.get(10)?,
    })
}

impl Store {
    /// Every schema pin of one user, optionally narrowed to one server URL.
    pub fn list_schema_pins(
        &self,
        user_id: &str,
        server_url: Option<&str>,
    ) -> Result<Vec<SchemaPinRow>> {
        let connection = self.connection()?;
        let mut out = Vec::new();
        if let Some(url) = server_url {
            let mut stmt = connection.prepare(&format!(
                "SELECT {PIN_COLUMNS} FROM mcp_tool_schema_pins
                 WHERE user_id = ?1 AND server_url = ?2
                 ORDER BY tool_name ASC"
            ))?;
            for row in stmt.query_map(params![user_id, url], pin_from_row)? {
                out.push(row?);
            }
        } else {
            let mut stmt = connection.prepare(&format!(
                "SELECT {PIN_COLUMNS} FROM mcp_tool_schema_pins
                 WHERE user_id = ?1
                 ORDER BY server_url ASC, tool_name ASC"
            ))?;
            for row in stmt.query_map(params![user_id], pin_from_row)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// The pin for one tool on one server, when the user has one.
    pub fn get_schema_pin(
        &self,
        user_id: &str,
        server_url: &str,
        tool_name: &str,
    ) -> Result<Option<SchemaPinRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                &format!(
                    "SELECT {PIN_COLUMNS} FROM mcp_tool_schema_pins
                     WHERE user_id = ?1 AND server_url = ?2 AND tool_name = ?3"
                ),
                params![user_id, server_url, tool_name],
                pin_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    /// The pin row by its id, scoped to the acting user.
    pub fn get_schema_pin_by_id(
        &self,
        user_id: &str,
        pin_id: &str,
    ) -> Result<Option<SchemaPinRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                &format!(
                    "SELECT {PIN_COLUMNS} FROM mcp_tool_schema_pins
                     WHERE user_id = ?1 AND id = ?2"
                ),
                params![user_id, pin_id],
                pin_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    /// Store or update a pin. On first sight both hashes and both schema
    /// bodies are the incoming ones and the status is `pinned`; on a re-sight
    /// only the last-seen fields move, and the caller sets the status.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_schema_pin(
        &self,
        user_id: &str,
        server_url: &str,
        tool_name: &str,
        schema_sha: &str,
        schema_json: &str,
        status: &str,
    ) -> Result<SchemaPinRow> {
        let now = chrono::Utc::now().to_rfc3339();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO mcp_tool_schema_pins
                (id, user_id, server_url, tool_name, schema_sha256, schema_json,
                 pinned_at, last_seen_at, last_schema_sha256, last_schema_json, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?5, ?6, ?8)
             ON CONFLICT(user_id, server_url, tool_name) DO UPDATE SET
                last_seen_at = excluded.last_seen_at,
                last_schema_sha256 = excluded.last_schema_sha256,
                last_schema_json = excluded.last_schema_json,
                status = excluded.status",
            params![
                new_id(),
                user_id,
                server_url,
                tool_name,
                schema_sha,
                schema_json,
                now,
                status
            ],
        )?;
        self.get_schema_pin(user_id, server_url, tool_name)?
            .ok_or_else(|| {
                crate::error::SeraError::Internal("schema pin vanished after upsert".into())
            })
    }

    /// Move only the `last_seen_at` / `last_schema_sha256` / `last_schema_json`
    /// fields, leaving the pinned hash, pinned body and status untouched. Used
    /// when a re-list shows the same schema as before (no change).
    pub fn touch_schema_pin(
        &self,
        user_id: &str,
        server_url: &str,
        tool_name: &str,
        last_schema_sha: &str,
        last_schema_json: &str,
    ) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339();
        let connection = self.connection()?;
        connection.execute(
            "UPDATE mcp_tool_schema_pins
             SET last_seen_at = ?4, last_schema_sha256 = ?5, last_schema_json = ?6
             WHERE user_id = ?1 AND server_url = ?2 AND tool_name = ?3",
            params![
                user_id,
                server_url,
                tool_name,
                now,
                last_schema_sha,
                last_schema_json
            ],
        )?;
        Ok(())
    }

    /// Set the status of one pin (`pinned`, `changed`, `blocked`, `removed`).
    pub fn update_pin_status(&self, user_id: &str, pin_id: &str, status: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE mcp_tool_schema_pins SET status = ?3
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, pin_id, status],
        )?;
        Ok(changed > 0)
    }

    /// Accept a schema change: the last-seen hash and body become the pinned
    /// ones and the status returns to `pinned`.
    pub fn accept_schema_change(&self, user_id: &str, pin_id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE mcp_tool_schema_pins
             SET schema_sha256 = last_schema_sha256,
                 schema_json = last_schema_json,
                 status = 'pinned'
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, pin_id],
        )?;
        Ok(changed > 0)
    }

    /// Pins whose last-seen hash differs from the pinned hash, or that are
    /// flagged `changed` / `removed`: everything the member has not accepted.
    pub fn list_changed_pins(&self, user_id: &str) -> Result<Vec<SchemaPinRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {PIN_COLUMNS} FROM mcp_tool_schema_pins
             WHERE user_id = ?1
               AND (last_schema_sha256 != schema_sha256
                    OR status IN ('changed', 'removed'))
             ORDER BY server_url ASC, tool_name ASC"
        ))?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![user_id], pin_from_row)? {
            out.push(row?);
        }
        Ok(out)
    }

    /// The status of one tool on one server, for the gateway's allowlist
    /// evaluation. `None` when the user has no pin for it.
    pub fn schema_pin_status(
        &self,
        user_id: &str,
        server_url: &str,
        tool_name: &str,
    ) -> Result<Option<String>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT status FROM mcp_tool_schema_pins
                 WHERE user_id = ?1 AND server_url = ?2 AND tool_name = ?3",
                params![user_id, server_url, tool_name],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(Into::into)
    }
}
