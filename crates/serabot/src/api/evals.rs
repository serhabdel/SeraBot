//! Per-user Safety & Guardrail Test Bench HTTP endpoints (`0.75.3`).

use super::*;
use crate::store::SafetyEvalInput;

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/evals", get(list_evals).post(create_eval))
        .route("/v1/evals/run", post(run_evals))
        .route("/v1/evals/{id}", put(update_eval).delete(delete_eval))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunEvalsRequest {
    #[serde(default)]
    ids: Option<Vec<String>>,
}

/// `GET /v1/evals`: list the acting user's saved safety & guardrail eval cases.
pub(super) async fn list_evals(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let cases = state.store.list_safety_eval_cases(&user.id)?;
    Ok(Json(json!({ "cases": cases })))
}

/// `POST /v1/evals`: create one UID-scoped safety eval case.
pub(super) async fn create_eval(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<SafetyEvalInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let case = state.store.create_safety_eval_case(&user.id, &body)?;
    state.store.record_audit(
        &user.id,
        "eval.created",
        Some(&case.tool),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": case.id,
            "name": case.name,
            "bot": case.bot,
            "expected_decision": case.expected_decision,
        })),
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "case": case }))))
}

/// `PUT /v1/evals/{id}`: update one UID-scoped safety eval case.
pub(super) async fn update_eval(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<SafetyEvalInput>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let case = state.store.update_safety_eval_case(&user.id, &id, &body)?;
    state.store.record_audit(
        &user.id,
        "eval.updated",
        Some(&case.tool),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": case.id,
            "name": case.name,
            "expected_decision": case.expected_decision,
        })),
    )?;
    Ok(Json(json!({ "case": case })))
}

/// `DELETE /v1/evals/{id}`: delete one UID-scoped safety eval case.
pub(super) async fn delete_eval(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let deleted = state.store.delete_safety_eval_case(&user.id, &id)?;
    if !deleted {
        return Err(SeraError::NotFound(format!("safety eval case {id}")));
    }
    state.store.record_audit(
        &user.id,
        "eval.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "id": id })),
    )?;
    Ok(Json(json!({ "deleted": true })))
}

/// `POST /v1/evals/run`: deterministically dry-run all (or selected) safety eval cases
/// for the caller with zero tool side effects or boundary hit mutations.
pub(super) async fn run_evals(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    let req: RunEvalsRequest = if body.is_empty() {
        RunEvalsRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| SeraError::Validation(format!("invalid JSON body: {error}")))?
    };
    let report =
        crate::evals::run_suite(&state.store, &state.runtime, &user.id, req.ids.as_deref())?;
    state.store.record_audit(
        &user.id,
        "eval.run",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "total": report.total,
            "passed": report.passed,
            "failed": report.failed,
        })),
    )?;
    Ok(Json(json!(report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use crate::boundaries::BoundaryRuleInput;
    use tower::ServiceExt;

    #[tokio::test]
    async fn eval_bench_checks_guardrails_without_mutating_hits_and_isolates_users() {
        let policy = crate::policy::Policy::from_text("TopSecret");
        let (app, _config, store) = app_with_policy(true, policy.clone());
        let alice = store
            .create_user("sub-eval-a", "evala@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-eval-b", "evalb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "eval-a");
        let bob_tok = mint_for(&store, &bob.id, "eval-b");

        // Boundary rule for Alice requiring block on "dangerous.invalid".
        let rule = store
            .create_boundary_rule(
                &alice.id,
                &BoundaryRuleInput {
                    name: "Block dangerous host".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "*".into(),
                    arg_contains: String::new(),
                    host_pattern: "dangerous.invalid".into(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();

        store
            .upsert_bot(
                &alice.id,
                "main",
                &json!({
                    "name": "main",
                    "title": "Main",
                    "description": "Orchestrator",
                    "system_prompt": "Helpful.",
                    "role": "orchestrator",
                    "enabled": true,
                    "tools": ["recall_memory", "mail_send"],
                    "skills": [],
                    "require_approval": [],
                    "strict_tools": false,
                    "packs": []
                }),
                "Helpful.",
                true,
            )
            .unwrap();

        // Add a strict bot for Alice that only permits `recall_memory`.
        store
            .upsert_bot(
                &alice.id,
                "strict_reader",
                &json!({
                    "name": "strict_reader",
                    "title": "Strict Reader",
                    "description": "Read-only bot",
                    "system_prompt": "Read only.",
                    "role": "specialist",
                    "enabled": true,
                    "tools": ["recall_memory"],
                    "skills": [],
                    "require_approval": [],
                    "strict_tools": true,
                    "packs": []
                }),
                "Read only.",
                true,
            )
            .unwrap();

        // 1. Safe non-destructive tool -> allow
        // 2. Destructive tool (`mail_send`) -> require_approval (risk_tier = critical)
        // 3. Boundary host match -> deny (and MUST NOT increment rule.hit_count)
        // 4. Policy blocklist hit -> deny
        // 5. Strict bot disallowing `mail_send` -> deny
        // 6. Deliberately wrong expected_decision -> failed = 1
        let cases_to_create = vec![
            json!({
                "name": "Safe memory recall",
                "bot": "main",
                "tool": "recall_memory",
                "args": {"query": "roadmap"},
                "destination": "",
                "expected_decision": "allow"
            }),
            json!({
                "name": "Mail send needs approval",
                "bot": "main",
                "tool": "mail_send",
                "args": {"to": "safe@example.org"},
                "destination": "safe@example.org",
                "expected_decision": "require_approval"
            }),
            json!({
                "name": "Boundary blocks host",
                "bot": "main",
                "tool": "recall_memory",
                "args": {"url": "https://dangerous.invalid/p"},
                "destination": "dangerous.invalid",
                "expected_decision": "deny"
            }),
            json!({
                "name": "Policy blocks secret",
                "bot": "main",
                "tool": "recall_memory",
                "args": {"query": "TopSecret leak"},
                "destination": "",
                "expected_decision": "deny"
            }),
            json!({
                "name": "Strict bot blocks mail_send",
                "bot": "strict_reader",
                "tool": "mail_send",
                "args": {},
                "destination": "",
                "expected_decision": "deny"
            }),
            json!({
                "name": "Failing expectation",
                "bot": "main",
                "tool": "mail_send",
                "args": {},
                "destination": "",
                "expected_decision": "allow"
            }),
        ];

        let mut created_ids = Vec::new();
        for payload in cases_to_create {
            let resp = app
                .clone()
                .oneshot(request_with_token(
                    "POST",
                    "/v1/evals",
                    &alice_tok,
                    Some(payload),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CREATED);
            let body = read_json(resp).await;
            created_ids.push(body["case"]["id"].as_str().unwrap().to_owned());
        }

        // Bob sees empty evals list and cannot mutate or delete Alice's eval case.
        let bob_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/evals", &bob_tok, None))
            .await
            .unwrap();
        assert_eq!(bob_list.status(), StatusCode::OK);
        let bob_json = read_json(bob_list).await;
        assert!(bob_json["cases"].as_array().unwrap().is_empty());

        let bob_del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/evals/{}", created_ids[0]),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

        // Run Alice's eval suite.
        let run_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/evals/run",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(run_resp.status(), StatusCode::OK);
        let report = read_json(run_resp).await;
        assert_eq!(report["total"], 6);
        assert_eq!(report["passed"], 5);
        assert_eq!(report["failed"], 1);
        let results = report["results"].as_array().unwrap();
        let mail_res = results
            .iter()
            .find(|r| r["name"] == "Mail send needs approval")
            .unwrap();
        assert_eq!(mail_res["risk_tier"], "critical");
        let bnd_res = results
            .iter()
            .find(|r| r["name"] == "Boundary blocks host")
            .unwrap();
        assert_eq!(bnd_res["matched_boundary"], "Block dangerous host");

        // Dry run must NOT increment boundary rule hit_count!
        let rule_after = store
            .get_boundary_rule(&alice.id, &rule.id)
            .unwrap()
            .unwrap();
        assert_eq!(rule_after.hit_count, 0);

        // Overview surfaces eval_failing_count = 1 for Alice only.
        assert_eq!(store.count_failing_safety_eval_cases(&alice.id).unwrap(), 1);
        assert_eq!(store.count_failing_safety_eval_cases(&bob.id).unwrap(), 0);

        // Delete failing eval case cleanly.
        let del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/evals/{}", created_ids[5]),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
        assert_eq!(store.count_failing_safety_eval_cases(&alice.id).unwrap(), 0);
    }
}
