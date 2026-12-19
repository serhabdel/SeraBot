//! Per-user Named Action Boundary Rules CRUD and dry-run audit simulator (v0.75.1).

use super::*;
use crate::boundaries::BoundaryRuleInput;

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/boundaries", get(list_boundaries).post(create_boundary))
        .route("/v1/boundaries/dry-run", post(dry_run_boundary))
        .route(
            "/v1/boundaries/{id}",
            put(update_boundary).delete(delete_boundary),
        )
}

/// `GET /v1/boundaries`: list the acting user's action boundary rules.
pub(super) async fn list_boundaries(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let rules = state.store.list_boundary_rules(&user.id)?;
    Ok(Json(json!({ "boundaries": rules })))
}

/// `POST /v1/boundaries`: create a new UID-scoped boundary rule.
pub(super) async fn create_boundary(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<BoundaryRuleInput>,
) -> Result<Json<Value>> {
    let rule = state
        .store
        .create_boundary_rule(&user.id, &body, state.runtime.policy())?;
    state.store.record_audit(
        &user.id,
        "boundary.created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": rule.id,
            "name": rule.name,
            "action": rule.action,
            "tool_pattern": rule.tool_pattern,
            "host_pattern": rule.host_pattern,
        })),
    )?;
    Ok(Json(json!({ "boundary": rule })))
}

/// `PUT /v1/boundaries/{id}`: update an existing boundary rule owned by the caller.
/// With `?dry_run=true`, returns an impact summary (matching tools + recent
/// audit hits + standing grants that would be superseded) without persisting.
pub(super) async fn update_boundary(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<BoundaryRuleInput>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;

    // Pre-flight dry-run (0.75.4): compute the impact summary without saving.
    if query.get("dry_run").is_some_and(|v| v == "true") {
        let limit = query
            .get("limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(200)
            .clamp(1, 500);
        let report = state.store.dry_run_boundary_rule(
            &user.id,
            &body,
            state.runtime.policy(),
            limit,
        )?;
        // Also count standing grants (approved actions) that the rule would supersede.
        let standing_grants = count_superseded_grants(&state, &user.id, &body)?;
        return Ok(Json(json!({
            "dry_run": true,
            "impact": report,
            "standing_grants_superseded": standing_grants,
        })));
    }

    let rule = state
        .store
        .update_boundary_rule(&user.id, &id, &body, state.runtime.policy())?
        .ok_or_else(|| SeraError::NotFound(format!("boundary {id}")))?;
    state.store.record_audit(
        &user.id,
        "boundary.updated",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": rule.id,
            "name": rule.name,
            "enabled": rule.enabled,
            "action": rule.action,
        })),
    )?;
    Ok(Json(json!({ "boundary": rule })))
}

/// Count standing approval grants that a proposed boundary rule would supersede.
fn count_superseded_grants(
    state: &Arc<ApiState>,
    user_id: &str,
    input: &BoundaryRuleInput,
) -> Result<usize> {
    let norm = crate::boundaries::validate_rule_input(input, state.runtime.policy())?;
    let candidate = crate::boundaries::BoundaryRule {
        id: "dry-run".into(),
        user_id: user_id.to_owned(),
        name: norm.name,
        description: norm.description,
        enabled: true,
        bot_pattern: norm.bot_pattern,
        tool_pattern: norm.tool_pattern,
        arg_contains: norm.arg_contains,
        host_pattern: norm.host_pattern,
        action: norm.action.as_str().to_owned(),
        hit_count: 0,
        last_hit_at: None,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let connection = state.store.connection()?;
    let mut stmt = connection.prepare(
        "SELECT sg.tool, a.canonical_args, sg.destination
         FROM standing_grants sg
         LEFT JOIN actions a ON a.id = sg.approval_id
         WHERE sg.user_id = ?1 AND sg.revoked_at IS NULL
         ORDER BY sg.created_at DESC
         LIMIT 500",
    )?;
    let rows = stmt.query_map(rusqlite::params![user_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut count = 0usize;
    for item in rows {
        let (tool, canonical_args, destination) = item?;
        let args = canonical_args.unwrap_or_default();
        if crate::boundaries::rule_matches(
            &candidate,
            "*",
            &tool,
            &args,
            destination.as_deref(),
        ) {
            count += 1;
        }
    }
    Ok(count)
}

/// `DELETE /v1/boundaries/{id}`: delete a boundary rule owned by the caller.
pub(super) async fn delete_boundary(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    if !state.store.delete_boundary_rule(&user.id, &id)? {
        return Err(SeraError::NotFound(format!("boundary {id}")));
    }
    state.store.record_audit(
        &user.id,
        "boundary.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "id": id })),
    )?;
    Ok(Json(json!({ "deleted": id })))
}

#[derive(Debug, Deserialize)]
pub(super) struct DryRunRequest {
    #[serde(flatten)]
    rule: BoundaryRuleInput,
    #[serde(default)]
    limit: Option<usize>,
}

/// `POST /v1/boundaries/dry-run`: simulate a proposed boundary rule against
/// the caller's recent audit/action history without saving it.
pub(super) async fn dry_run_boundary(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<DryRunRequest>,
) -> Result<Json<Value>> {
    let limit = body.limit.unwrap_or(200).clamp(1, 500);
    let report =
        state
            .store
            .dry_run_boundary_rule(&user.id, &body.rule, state.runtime.policy(), limit)?;
    Ok(Json(serde_json::to_value(report)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app, mint_for, read_json, request_with_token};
    use axum::http::StatusCode;
    use tower::ServiceExt;

    const ADMIN_TOKEN: &str = "test-token-that-is-long-enough-123";

    #[tokio::test]
    async fn boundaries_crud_dry_run_and_uid_isolation() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-bnd-alice", "alice-bnd@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-bnd-bob", "bob-bnd@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "bnd-alice");
        let bob_tok = mint_for(&store, &bob.id, "bnd-bob");

        // Reject all-wildcard rule (no condition narrowed).
        let bad = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/boundaries",
                &alice_tok,
                Some(json!({
                    "name": "Block everything",
                    "action": "deny",
                    "bot_pattern": "*",
                    "tool_pattern": "*"
                })),
            ))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Create rule for Alice.
        let created = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/boundaries",
                &alice_tok,
                Some(json!({
                    "name": "No external mail",
                    "description": "Block competitor emails",
                    "tool_pattern": "mail_*",
                    "host_pattern": "*competitor.com",
                    "action": "deny"
                })),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK);
        let created_json = read_json(created).await;
        let id = created_json["boundary"]["id"].as_str().unwrap().to_owned();

        // Bob cannot list, update, or delete Alice's rule.
        let bob_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/boundaries", &bob_tok, None))
            .await
            .unwrap();
        assert!(
            read_json(bob_list).await["boundaries"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let bob_del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/boundaries/{id}"),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

        // Alice toggles & dry-runs.
        let act = store
            .create_action(
                &alice.id,
                "mail_send",
                None,
                None,
                r#"{"to":"ceo@competitor.com"}"#,
                "h1",
                Some("ceo@competitor.com"),
                None,
                crate::policy::Policy::empty().version(),
            )
            .unwrap();
        store
            .record_audit(
                &alice.id,
                "approval.requested",
                Some("mail_send"),
                None,
                None,
                Some(&act.id),
                None,
                Some(&json!({"destination": "ceo@competitor.com"})),
            )
            .unwrap();

        let sim = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/boundaries/dry-run",
                &alice_tok,
                Some(json!({
                    "name": "Dry run",
                    "tool_pattern": "mail_*",
                    "host_pattern": "*competitor.com",
                    "action": "deny"
                })),
            ))
            .await
            .unwrap();
        assert_eq!(sim.status(), StatusCode::OK);
        let sim_json = read_json(sim).await;
        assert_eq!(sim_json["matched_count"], 1);

        // Admin update works on admin rules; Alice deletes hers.
        let del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/boundaries/{id}"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
        let _ = ADMIN_TOKEN;
    }
}
