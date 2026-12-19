//! Budget circuit breakers & route ROI HTTP endpoints (0.75.4, pillar 4).
//!
//! All routes are UID-scoped through the acting user's session: every store
//! call takes `user.id` first. Policy changes are audited; the breaker itself
//! only ever gates scheduled routines, never interactive chat.

use super::*;
use crate::budget_policy::BudgetPolicyInput;

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/budget", get(get_budget).put(put_budget))
        .route("/v1/analytics/route-roi", get(get_route_roi))
        .route("/v1/analytics/tool-footprint", get(get_tool_footprint))
        .route("/v1/providers/{id}/canary", post(post_provider_canary))
}

/// `GET /v1/budget`: the acting user's current budget status and policy.
pub(super) async fn get_budget(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let check = crate::budget_policy::check_budget(&state.store, &user.id, Utc::now())?;
    let policy = state.store.get_budget_policy(&user.id)?;
    Ok(Json(json!({
        "status": check.status,
        "spent_cents": check.spent_cents,
        "budget_cents": check.budget_cents,
        "percent": check.percent,
        "mode": check.mode,
        "policy": policy,
        // The breaker only ever gates scheduled routines.
        "interactive_chat": "always_available",
    })))
}

/// `PUT /v1/budget`: save the acting user's budget policy (mode, monthly
/// budget in cents, optional fallback route). Audited as
/// `budget.policy_updated`.
pub(super) async fn put_budget(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<BudgetPolicyInput>,
) -> Result<Json<Value>> {
    let policy = state.store.set_budget_policy(&user.id, &body)?;
    state.store.record_audit(
        &user.id,
        "budget.policy_updated",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "mode": policy.mode,
            "monthly_budget_cents": policy.monthly_budget_cents,
            "fallback_route": policy.fallback_route,
        })),
    )?;
    let check = crate::budget_policy::check_budget(&state.store, &user.id, Utc::now())?;
    Ok(Json(json!({
        "policy": policy,
        "status": check.status,
        "mode": check.mode,
        "spent_cents": check.spent_cents,
        "budget_cents": check.budget_cents,
        "percent": check.percent,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DaysQuery {
    #[serde(default = "default_days")]
    days: i64,
}

fn default_days() -> i64 {
    30
}

/// `GET /v1/analytics/route-roi?days=N`: the ROI breakdown per bot and per
/// routine over the last N days (default 30, max 365).
pub(super) async fn get_route_roi(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<DaysQuery>,
) -> Result<Json<Value>> {
    let days = query.days.clamp(1, 365);
    let since = Utc::now() - chrono::Duration::days(days);
    let report = crate::budget_policy::compute_route_roi(&state.store, &user.id, since)?;
    Ok(Json(json!({
        "days": days,
        "per_bot": report.per_bot,
        "per_routine": report.per_routine,
    })))
}

/// `GET /v1/analytics/tool-footprint?days=N`: the tool-pack footprint advisor
/// over the last N days (default 30, max 365).
pub(super) async fn get_tool_footprint(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<DaysQuery>,
) -> Result<Json<Value>> {
    let report = crate::budget_policy::tool_footprint_analysis(
        &state.store,
        &state.runtime,
        &user.id,
        query.days,
    )?;
    Ok(Json(json!(report)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CanaryRequest {
    #[serde(default)]
    model: Option<String>,
    /// Run the live prompt-adherence call (default true). `false` is a dry
    /// run: boundary and schema still run, adherence is reported skipped.
    #[serde(default = "default_live")]
    live: bool,
}

fn default_live() -> bool {
    true
}

impl Default for CanaryRequest {
    fn default() -> Self {
        CanaryRequest {
            model: None,
            live: true,
        }
    }
}

/// `POST /v1/providers/{id}/canary`: run the synthetic boundary, schema and
/// prompt-adherence checks against one provider route before it is promoted.
/// Body is optional: `{ "model": "..." }` picks the model; without it the
/// provider's first advertised model is used. Audited as `provider.canary`.
pub(super) async fn post_provider_canary(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    let req: CanaryRequest = if body.is_empty() {
        CanaryRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| SeraError::Validation(format!("invalid JSON body: {error}")))?
    };
    let report = crate::evals::canary_route(
        &state.runtime,
        &user.id,
        &id,
        req.model.as_deref(),
        req.live,
    )
    .await?;
    state.store.record_audit(
        &user.id,
        "provider.canary",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "provider": report.provider,
            "model": report.model,
            "passed": report.passed,
            "checks": report.checks.iter().map(|check| json!({
                "name": check.name,
                "passed": check.passed,
                "skipped": check.skipped,
            })).collect::<Vec<_>>(),
        })),
    )?;
    Ok(Json(json!(report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use tower::ServiceExt;

    fn policy_body(mode: &str, cents: i64, fallback: Option<Value>) -> Value {
        json!({
            "mode": mode,
            "monthly_budget_cents": cents,
            "fallback_route": fallback,
        })
    }

    #[tokio::test]
    async fn budget_policy_crud_is_audited_and_uid_scoped() {
        let policy = crate::policy::Policy::from_text("TopSecret");
        let (app, _config, store) = app_with_policy(true, policy);
        let alice = store
            .create_user("sub-budget-a", "ba@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-budget-b", "bb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "budget-a");
        let bob_tok = mint_for(&store, &bob.id, "budget-b");

        // Fresh user: no budget, ok status.
        let resp = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/budget", &alice_tok, None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["status"], "ok");
        assert_eq!(body["budget_cents"], 0);
        assert_eq!(body["policy"], Value::Null);
        assert_eq!(body["interactive_chat"], "always_available");

        // downgrade_routines without a fallback route is rejected.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/budget",
                &alice_tok,
                Some(policy_body("downgrade_routines", 5_000, None)),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // A valid policy saves and is audited.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/budget",
                &alice_tok,
                Some(policy_body(
                    "downgrade_routines",
                    5_000,
                    Some(json!({"provider": "cheap", "model": "small"})),
                )),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["policy"]["mode"], "downgrade_routines");
        assert_eq!(body["policy"]["monthly_budget_cents"], 5_000);
        assert_eq!(body["policy"]["fallback_route"]["provider"], "cheap");

        let audits = store
            .query_audit(&crate::store::AuditFilter {
                scoped_user_id: Some(&alice.id),
                event: Some("budget.policy_updated"),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(audits.len(), 1);

        // Bob sees none of Alice's policy and cannot change it.
        let resp = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/budget", &bob_tok, None))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert_eq!(body["policy"], Value::Null);
        assert_eq!(body["budget_cents"], 0);
        assert_eq!(
            store
                .get_budget_policy(&alice.id)
                .unwrap()
                .unwrap()
                .monthly_budget_cents,
            5_000
        );

        // Unknown modes are rejected.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/budget",
                &alice_tok,
                Some(policy_body("yolo", 100, None)),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn route_roi_and_tool_footprint_are_uid_scoped() {
        let (app, _config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let alice = store
            .create_user("sub-roi-a", "ra@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-roi-b", "rb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "roi-a");
        let bob_tok = mint_for(&store, &bob.id, "roi-b");

        // Record ROI samples for Alice only.
        for latency in [100, 300] {
            store
                .record_route_roi_sample(&crate::store_budget_policy::RouteRoiSample {
                    user_id: alice.id.clone(),
                    bot_name: "main".into(),
                    routine_name: String::new(),
                    cache_read_tokens: 500,
                    cache_write_tokens: 0,
                    total_tokens: 2_000,
                    latency_ms: latency,
                    cost_cents: 3,
                })
                .unwrap();
        }
        store
            .record_route_roi_sample(&crate::store_budget_policy::RouteRoiSample {
                user_id: alice.id.clone(),
                bot_name: "main".into(),
                routine_name: "morning_brief".into(),
                cache_read_tokens: 100,
                cache_write_tokens: 0,
                total_tokens: 1_000,
                latency_ms: 250,
                cost_cents: 2,
            })
            .unwrap();
        store
            .record_route_roi_failover(&alice.id, "main", "morning_brief")
            .unwrap();

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/analytics/route-roi",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        let per_bot = body["per_bot"].as_array().unwrap();
        assert_eq!(per_bot.len(), 1);
        assert_eq!(per_bot[0]["name"], "main");
        assert_eq!(per_bot[0]["total_tokens"], 5_000);
        assert_eq!(per_bot[0]["cost_cents"], 8);
        assert_eq!(per_bot[0]["latency_p50_ms"], 250);
        let per_routine = body["per_routine"].as_array().unwrap();
        assert_eq!(per_routine.len(), 1);
        assert_eq!(per_routine[0]["name"], "morning_brief");
        assert_eq!(per_routine[0]["failover_count"], 1);

        // Bob sees an empty report.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/analytics/route-roi",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert!(body["per_bot"].as_array().unwrap().is_empty());
        assert!(body["per_routine"].as_array().unwrap().is_empty());

        // Footprint: a bot with a preloaded pack and no calls is prunable.
        store
            .upsert_bot(
                &alice.id,
                "fp_bot",
                &json!({
                    "name": "fp_bot",
                    "title": "FP",
                    "description": "footprint test",
                    "system_prompt": "Helpful.",
                    "role": "specialist",
                    "enabled": true,
                    "tools": [],
                    "skills": [],
                    "require_approval": [],
                    "strict_tools": false,
                    "packs": ["office"]
                }),
                "Helpful.",
                true,
            )
            .unwrap();
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/analytics/tool-footprint",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        let bots = body["bots"].as_array().unwrap();
        let fp = bots.iter().find(|b| b["bot"] == "fp_bot").unwrap();
        assert!(fp["preloaded_tools"].as_i64().unwrap() > 0);
        assert!(fp["est_pack_tokens"].as_i64().unwrap() > 0);
        assert!(!fp["unused_tools"].as_array().unwrap().is_empty());
        assert_eq!(fp["prunable"], true);

        // Bob's footprint does not include Alice's bot.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/analytics/tool-footprint",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert!(
            body["bots"]
                .as_array()
                .unwrap()
                .iter()
                .all(|b| b["bot"] != "fp_bot")
        );
    }

    #[tokio::test]
    async fn canary_reports_checks_and_isolates_users() {
        let (app, config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let alice = store
            .create_user("sub-canary-a", "ca@example.example", "Alice")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "canary-a");

        // Unknown provider: 404.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/providers/nope/canary",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // The configured default provider, dry run (live: false): boundary + schema
        // pass; prompt_adherence is skipped instead of hitting the network.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/providers/default/canary",
                &alice_tok,
                Some(json!({"model": config.llm.model, "live": false})),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["provider"], "default");
        assert_eq!(body["model"], config.llm.model);
        let checks = body["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 3);
        let by_name = |name: &str| {
            checks
                .iter()
                .find(|c| c["name"] == name)
                .unwrap_or_else(|| panic!("missing check {name}"))
        };
        assert_eq!(by_name("boundary")["passed"], true);
        assert_eq!(by_name("schema")["passed"], true);
        assert_eq!(by_name("prompt_adherence")["skipped"], true);
        assert_eq!(body["passed"], true);

        // The canary was audited for Alice.
        let audits = store
            .query_audit(&crate::store::AuditFilter {
                scoped_user_id: Some(&alice.id),
                event: Some("provider.canary"),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(audits.len(), 1);
    }
}
