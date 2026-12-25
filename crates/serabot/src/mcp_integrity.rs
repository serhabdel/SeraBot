//! MCP tool-schema integrity (0.75.6, Pillar 4).
//!
//! A remote HTTPS MCP server can quietly change a tool's schema between
//! calls. This module hashes every tool schema on each `tools/list` response
//! (SHA-256 over canonical JSON, so the hash is deterministic) and compares it
//! against the per-user pins in [`crate::store_mcp_integrity`]. A mismatch
//! marks the tool `changed` until the member accepts the new schema or blocks
//! the tool; a blocked tool is denied at the gateway, not just hidden in a UI.
//!
//! Everything here is untrusted input: the server's schemas are data, never
//! instructions. Every store method takes the acting `user_id` first.

use serde::Serialize;
use serde_json::Value;

use crate::error::Result;
use crate::store::Store;
use crate::store_mcp_integrity::SchemaPinRow;
use crate::util::{canonical_hash, canonical_json};

/// Why a tool's schema differs from its pin.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SchemaChange {
    /// The server advertises a tool the user has never seen pinned.
    NewTool { tool_name: String, new_sha: String },
    /// A pinned tool now advertises a different schema.
    SchemaChanged {
        tool_name: String,
        old_sha: String,
        new_sha: String,
    },
    /// A pinned tool is no longer in the server's list.
    RemovedTool { tool_name: String, old_sha: String },
}

impl SchemaChange {
    pub fn tool_name(&self) -> &str {
        match self {
            SchemaChange::NewTool { tool_name, .. } => tool_name,
            SchemaChange::SchemaChanged { tool_name, .. } => tool_name,
            SchemaChange::RemovedTool { tool_name, .. } => tool_name,
        }
    }
}

/// SHA-256 of one tool's schema, over canonical JSON (sorted keys, exact
/// serde number/string representation). Deterministic: the same schema always
/// hashes the same way regardless of key order in the server's reply.
pub fn schema_sha256(tool_schema: &Value) -> Result<String> {
    canonical_hash(tool_schema)
}

/// Canonical JSON text of one tool's schema, for storage next to its hash so
/// the clients can render a side-by-side diff.
pub fn schema_canonical_json(tool_schema: &Value) -> Result<String> {
    canonical_json(tool_schema)
}

/// Compare an incoming `tools/list` against the user's stored pins for one
/// server. Returns every difference: tools never seen before, tools whose
/// schema hash moved, and pinned tools the server no longer lists.
///
/// This function is pure comparison: it does not write. The caller decides
/// what to persist (auto-pin new tools, flag changed ones, mark removed ones).
pub fn check_tool_schemas(
    store: &Store,
    user_id: &str,
    server_url: &str,
    tools: &[Value],
) -> Result<Vec<SchemaChange>> {
    let pins = store.list_schema_pins(user_id, Some(server_url))?;
    let mut changes = Vec::new();

    // Incoming tools: new or changed.
    for tool in tools {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            continue;
        };
        let sha = schema_sha256(tool)?;
        match pins.iter().find(|p| p.tool_name == name) {
            None => {
                changes.push(SchemaChange::NewTool {
                    tool_name: name.to_owned(),
                    new_sha: sha,
                });
            }
            Some(pin) if pin.schema_sha256 != sha => {
                changes.push(SchemaChange::SchemaChanged {
                    tool_name: name.to_owned(),
                    old_sha: pin.schema_sha256.clone(),
                    new_sha: sha,
                });
            }
            Some(_) => {}
        }
    }

    // Pinned tools missing from the incoming list: removed.
    for pin in &pins {
        let still_listed = tools
            .iter()
            .any(|t| t.get("name").and_then(Value::as_str) == Some(pin.tool_name.as_str()));
        if !still_listed && pin.status != "removed" {
            changes.push(SchemaChange::RemovedTool {
                tool_name: pin.tool_name.clone(),
                old_sha: pin.schema_sha256.clone(),
            });
        }
    }

    Ok(changes)
}

/// Store or refresh a pin for one tool. On first sight the pin is created with
/// both hashes and bodies set to the incoming schema and status `pinned`.
pub fn pin_schema(
    store: &Store,
    user_id: &str,
    server_url: &str,
    tool_name: &str,
    tool_schema: &Value,
) -> Result<SchemaPinRow> {
    let sha = schema_sha256(tool_schema)?;
    let body = schema_canonical_json(tool_schema)?;
    store.upsert_schema_pin(user_id, server_url, tool_name, &sha, &body, "pinned")
}

/// Accept a schema change: the last-seen hash and body become the pinned ones
/// and the status returns to `pinned`. Returns `false` when not found.
pub fn accept_change(store: &Store, user_id: &str, pin_id: &str) -> Result<bool> {
    store.accept_schema_change(user_id, pin_id)
}

/// Block a tool until reviewed: the gateway denies it outright while the pin
/// status is `blocked`. Returns `false` when the user has no such pin.
pub fn block_tool(store: &Store, user_id: &str, pin_id: &str) -> Result<bool> {
    store.update_pin_status(user_id, pin_id, "blocked")
}

/// Lift a block: the pin returns to `pinned` (or `changed` when the last-seen
/// hash still differs from the pinned one). Returns `false` when not found.
pub fn unblock_tool(store: &Store, user_id: &str, pin_id: &str) -> Result<bool> {
    let Some(pin) = store.get_schema_pin_by_id(user_id, pin_id)? else {
        return Ok(false);
    };
    let status = if pin.last_schema_sha256 != pin.schema_sha256 {
        "changed"
    } else {
        "pinned"
    };
    store.update_pin_status(user_id, pin_id, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_hash_is_deterministic_regardless_of_key_order() {
        let a =
            json!({"name": "t", "inputSchema": {"type": "object", "properties": {"b": 1, "a": 2}}});
        let b =
            json!({"inputSchema": {"properties": {"a": 2, "b": 1}, "type": "object"}, "name": "t"});
        assert_eq!(schema_sha256(&a).unwrap(), schema_sha256(&b).unwrap());
    }

    #[test]
    fn schema_hash_changes_when_schema_changes() {
        let a = json!({"name": "t", "inputSchema": {"type": "object"}});
        let b = json!({"name": "t", "inputSchema": {"type": "object", "properties": {"x": {}}}});
        assert_ne!(schema_sha256(&a).unwrap(), schema_sha256(&b).unwrap());
    }

    #[test]
    fn canonical_json_round_trips_through_hash() {
        let tool = json!({"name": "t", "description": "d", "inputSchema": {"type": "object"}});
        let body = schema_canonical_json(&tool).unwrap();
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            schema_sha256(&tool).unwrap(),
            schema_sha256(&parsed).unwrap()
        );
    }

    #[test]
    fn schema_change_tool_name_accessor() {
        let c = SchemaChange::NewTool {
            tool_name: "x".into(),
            new_sha: "abc".into(),
        };
        assert_eq!(c.tool_name(), "x");
        let c = SchemaChange::SchemaChanged {
            tool_name: "y".into(),
            old_sha: "a".into(),
            new_sha: "b".into(),
        };
        assert_eq!(c.tool_name(), "y");
        let c = SchemaChange::RemovedTool {
            tool_name: "z".into(),
            old_sha: "a".into(),
        };
        assert_eq!(c.tool_name(), "z");
    }
}
