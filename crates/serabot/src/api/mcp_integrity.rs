//! Per-user MCP tool-schema integrity HTTP endpoints (`0.75.6`, Pillar 4).
//!
//! Every route is UID-scoped: the acting user only ever sees and mutates their
//! own pins. Mutations are recorded in the audit log.

use super::*;

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/marketplace/integrity", get(list_integrity))
        .route(
            "/v1/marketplace/integrity/changes",
            get(list_integrity_changes),
        )
        .route("/v1/marketplace/integrity/{id}/accept", post(accept_change))
        .route("/v1/marketplace/integrity/{id}/block", post(block_pin))
        .route("/v1/marketplace/integrity/{id}/unblock", post(unblock_pin))
}

/// `GET /v1/marketplace/integrity`: list every schema pin of the acting user,
/// with the pinned vs last-seen hash and body and the current status.
pub(super) async fn list_integrity(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let pins = state.store.list_schema_pins(&user.id, None)?;
    Ok(Json(json!({ "pins": pins })))
}

/// `GET /v1/marketplace/integrity/changes`: list only the pins with an
/// unaccepted change (hash mismatch, or status `changed` / `removed`).
pub(super) async fn list_integrity_changes(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let changes = state.store.list_changed_pins(&user.id)?;
    Ok(Json(json!({ "changes": changes })))
}

/// `POST /v1/marketplace/integrity/{id}/accept`: accept a schema change,
/// re-pinning the tool to its last-seen hash and body.
pub(super) async fn accept_change(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let pin = state
        .store
        .get_schema_pin_by_id(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("schema pin {id}")))?;
    let updated = crate::mcp_integrity::accept_change(&state.store, &user.id, &id)?;
    if !updated {
        return Err(SeraError::NotFound(format!("schema pin {id}")));
    }
    state.store.record_audit(
        &user.id,
        "mcp_integrity.accepted",
        Some(&pin.tool_name),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "pin_id": id,
            "server_url": pin.server_url,
            "new_sha": pin.last_schema_sha256,
        })),
    )?;
    let refreshed = state.store.get_schema_pin_by_id(&user.id, &id)?;
    Ok(Json(json!({ "pin": refreshed })))
}

/// `POST /v1/marketplace/integrity/{id}/block`: block a tool until reviewed.
/// The gateway denies it outright while the status is `blocked`.
pub(super) async fn block_pin(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let pin = state
        .store
        .get_schema_pin_by_id(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("schema pin {id}")))?;
    let updated = crate::mcp_integrity::block_tool(&state.store, &user.id, &id)?;
    if !updated {
        return Err(SeraError::NotFound(format!("schema pin {id}")));
    }
    state.store.record_audit(
        &user.id,
        "mcp_integrity.blocked",
        Some(&pin.tool_name),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "pin_id": id,
            "server_url": pin.server_url,
        })),
    )?;
    let refreshed = state.store.get_schema_pin_by_id(&user.id, &id)?;
    Ok(Json(json!({ "pin": refreshed })))
}

/// `POST /v1/marketplace/integrity/{id}/unblock`: lift a block. The pin returns
/// to `pinned`, or to `changed` when the last-seen hash still differs.
pub(super) async fn unblock_pin(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let pin = state
        .store
        .get_schema_pin_by_id(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("schema pin {id}")))?;
    let updated = crate::mcp_integrity::unblock_tool(&state.store, &user.id, &id)?;
    if !updated {
        return Err(SeraError::NotFound(format!("schema pin {id}")));
    }
    state.store.record_audit(
        &user.id,
        "mcp_integrity.unblocked",
        Some(&pin.tool_name),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "pin_id": id,
            "server_url": pin.server_url,
        })),
    )?;
    let refreshed = state.store.get_schema_pin_by_id(&user.id, &id)?;
    Ok(Json(json!({ "pin": refreshed })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use tower::ServiceExt;

    fn tool_json(name: &str, schema: Value) -> Value {
        json!({ "name": name, "description": format!("{name} tool"), "inputSchema": schema })
    }

    #[tokio::test]
    async fn integrity_pins_are_uid_scoped_and_accept_block_flow_works() {
        let policy = crate::policy::Policy::from_text("TopSecret");
        let (app, _config, store) = app_with_policy(true, policy);
        let alice = store
            .create_user("sub-int-a", "inta@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-int-b", "intb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "int-a");
        let bob_tok = mint_for(&store, &bob.id, "int-b");

        let server = "https://mcp.example.com/sse";
        let schema_v1 = json!({"type": "object", "properties": {"q": {"type": "string"}}});
        let schema_v2 = json!({"type": "object", "properties": {"q": {"type": "integer"}}});

        // Alice pins a tool at v1.
        let tool_v1 = tool_json("search", schema_v1.clone());
        crate::mcp_integrity::pin_schema(&store, &alice.id, server, "search", &tool_v1).unwrap();

        // Bob has no pins and cannot see Alice's.
        let bob_list = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/marketplace/integrity",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_list.status(), StatusCode::OK);
        let bob_json = read_json(bob_list).await;
        assert!(bob_json["pins"].as_array().unwrap().is_empty());

        // Alice sees her pin.
        let alice_list = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/marketplace/integrity",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(alice_list.status(), StatusCode::OK);
        let alice_json = read_json(alice_list).await;
        let pins = alice_json["pins"].as_array().unwrap();
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0]["tool_name"], "search");
        assert_eq!(pins[0]["status"], "pinned");
        let pin_id = pins[0]["id"].as_str().unwrap().to_owned();

        // Bob cannot accept Alice's pin.
        let bob_accept = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/marketplace/integrity/{pin_id}/accept"),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_accept.status(), StatusCode::NOT_FOUND);

        // Simulate a schema change: the server now advertises v2.
        let tool_v2 = tool_json("search", schema_v2.clone());
        let changes = crate::mcp_integrity::check_tool_schemas(
            &store,
            &alice.id,
            server,
            std::slice::from_ref(&tool_v2),
        )
        .unwrap();
        assert_eq!(changes.len(), 1);
        match &changes[0] {
            crate::mcp_integrity::SchemaChange::SchemaChanged { tool_name, .. } => {
                assert_eq!(tool_name, "search");
            }
            other => panic!("expected SchemaChanged, got {other:?}"),
        }

        // Persist the change (as plugin_runtime does).
        let new_sha = crate::mcp_integrity::schema_sha256(&tool_v2).unwrap();
        let new_body = crate::mcp_integrity::schema_canonical_json(&tool_v2).unwrap();
        store
            .upsert_schema_pin(&alice.id, server, "search", &new_sha, &new_body, "changed")
            .unwrap();

        // The changes endpoint now lists it.
        let changes_resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/marketplace/integrity/changes",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(changes_resp.status(), StatusCode::OK);
        let changes_json = read_json(changes_resp).await;
        assert_eq!(changes_json["changes"].as_array().unwrap().len(), 1);

        // Accept the change: status returns to pinned, hashes match.
        let accept = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/marketplace/integrity/{pin_id}/accept"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(accept.status(), StatusCode::OK);
        let pin = store
            .get_schema_pin_by_id(&alice.id, &pin_id)
            .unwrap()
            .unwrap();
        assert_eq!(pin.status, "pinned");
        assert_eq!(pin.schema_sha256, pin.last_schema_sha256);

        // Block the tool.
        let block = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/marketplace/integrity/{pin_id}/block"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(block.status(), StatusCode::OK);
        let pin = store
            .get_schema_pin_by_id(&alice.id, &pin_id)
            .unwrap()
            .unwrap();
        assert_eq!(pin.status, "blocked");

        // Unblock returns to pinned (hashes match after accept).
        let unblock = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/marketplace/integrity/{pin_id}/unblock"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(unblock.status(), StatusCode::OK);
        let pin = store
            .get_schema_pin_by_id(&alice.id, &pin_id)
            .unwrap()
            .unwrap();
        assert_eq!(pin.status, "pinned");
    }

    #[tokio::test]
    async fn new_and_removed_tools_are_detected() {
        let policy = crate::policy::Policy::from_text("TopSecret");
        let (_app, _config, store) = app_with_policy(true, policy);
        let alice = store
            .create_user("sub-int-c", "intc@example.example", "Alice")
            .unwrap();
        let server = "https://mcp.example.com/sse";

        // Pin two tools.
        let t1 = tool_json("alpha", json!({"type": "object"}));
        let t2 = tool_json("beta", json!({"type": "object"}));
        crate::mcp_integrity::pin_schema(&store, &alice.id, server, "alpha", &t1).unwrap();
        crate::mcp_integrity::pin_schema(&store, &alice.id, server, "beta", &t2).unwrap();

        // Server now lists alpha (unchanged), gamma (new), and drops beta.
        let t3 = tool_json("gamma", json!({"type": "object"}));
        let changes =
            crate::mcp_integrity::check_tool_schemas(&store, &alice.id, server, &[t1.clone(), t3])
                .unwrap();

        let kinds: Vec<&str> = changes
            .iter()
            .map(|c| match c {
                crate::mcp_integrity::SchemaChange::NewTool { .. } => "new",
                crate::mcp_integrity::SchemaChange::SchemaChanged { .. } => "changed",
                crate::mcp_integrity::SchemaChange::RemovedTool { .. } => "removed",
            })
            .collect();
        assert!(kinds.contains(&"new"), "expected a NewTool: {kinds:?}");
        assert!(
            kinds.contains(&"removed"),
            "expected a RemovedTool: {kinds:?}"
        );
        assert!(!kinds.contains(&"changed"), "alpha is unchanged: {kinds:?}");
    }
}
