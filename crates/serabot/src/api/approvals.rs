use super::*;

pub(super) fn task_view(task: &Task) -> Value {
    json!({
        "id": task.id,
        "kind": task.kind,
        "bot": task.bot,
        "status": task.status,
        "attempts": task.attempts,
        "created_at": task.created_at,
        "run_after": task.run_after,
    })
}

pub(super) async fn task(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let task = state.store.get_task(&user.id, &id)?;
    Ok(Json(json!({"task": task_view(&task)})))
}

/// True when this tool's approval requires WebAuthn step-up for the acting
/// user: the feature is enabled, the tool is Critical tier, and the member has
/// at least one registered passkey. Members without a passkey always keep the
/// single-tap flow.
pub(super) fn webauthn_required_for(state: &ApiState, tool: &str, has_passkeys: bool) -> bool {
    state.config.webauthn.enabled
        && has_passkeys
        && crate::gateway::approval_risk_tier(tool) == crate::gateway::ApprovalRiskTier::Critical
}

pub(super) async fn list_approvals(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let has_passkeys = state.config.webauthn.enabled
        && state.store.has_webauthn_credentials(&user.id)?;
    let approvals = state
        .store
        .list_pending_approvals(&user.id, 100)?
        .into_iter()
        .map(|approval| {
            let headline = approval
                .summary
                .split_once("\nPayload:")
                .map(|(head, _)| head.trim())
                .unwrap_or_else(|| approval.summary.trim());
            let webauthn_required =
                webauthn_required_for(&state, &approval.tool, has_passkeys);
            json!({
                "id": approval.id,
                "action_id": approval.action_id,
                "tool": approval.tool,
                "risk_tier": crate::gateway::approval_risk_tier(&approval.tool).as_str(),
                "summary": approval.summary,
                "headline": headline,
                "expires_at": approval.expires_at,
                "webauthn_required": webauthn_required,
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"approvals": approvals})))
}

/// `GET /v1/overview`: UID-scoped unified governance & automation summary
/// shared across Desktop Today and Mobile Today command views (v0.75.2).
pub(super) async fn overview(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let pending_approvals = state.store.list_pending_approvals(&user.id, 100)?.len();
    let paused_routines = state
        .store
        .list_routines(&user.id)?
        .into_iter()
        .filter(|r| {
            r.paused_reason
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
        })
        .map(|r| {
            json!({
                "name": r.name,
                "consecutive_failures": r.consecutive_failures,
                "paused_reason": r.paused_reason,
            })
        })
        .collect::<Vec<_>>();
    let pending_skill_proposals = state
        .store
        .list_skill_proposals(&user.id, Some("pending"))?
        .len();
    let boundaries = state.store.list_boundary_rules(&user.id)?;
    let active_boundaries = boundaries.iter().filter(|r| r.enabled).count();
    let boundary_hits: i64 = boundaries.iter().map(|r| r.hit_count).sum();
    let custom_tools_enabled = state
        .store
        .list_custom_tools(&user.id)?
        .into_iter()
        .filter(|t| t.enabled)
        .count();
    let python_ready = state.python_workspace.status().ready;
    let automation = state.store.get_automation_state(&user.id)?;
    let pending_memory_reviews =
        crate::memory_review::candidates(&state.store, &user.id, chrono::Utc::now(), 50)?.len();
    let eval_failing_count = state.store.count_failing_safety_eval_cases(&user.id)?;
    Ok(Json(json!({
        "pending_approvals": pending_approvals,
        "paused_routines": paused_routines,
        "pending_skill_proposals": pending_skill_proposals,
        "active_boundaries": active_boundaries,
        "boundary_hits": boundary_hits,
        "custom_tools_enabled": custom_tools_enabled,
        "python_ready": python_ready,
        "automation_frozen": automation.frozen,
        "automation_freeze_reason": automation.freeze_reason,
        "pending_memory_reviews": pending_memory_reviews,
        "eval_failing_count": eval_failing_count,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct DecideRequest {
    decision: String,
    #[serde(default)]
    note: Option<String>,
}

pub(super) async fn decide_approval(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<DecideRequest>,
) -> Result<Json<Value>> {
    if request
        .note
        .as_ref()
        .is_some_and(|note| note.chars().count() > 1000)
    {
        return Err(SeraError::Validation("note is too long".into()));
    }
    let decision = match request.decision.as_str() {
        "once" => Decision::Once,
        "always" => Decision::Always,
        "deny" => Decision::Deny,
        _ => {
            return Err(SeraError::Validation(
                "decision must be once, always, or deny".into(),
            ));
        }
    };
    // Step-up (0.75.6): a Critical approval for a member with a registered
    // passkey must be confirmed through WebAuthn
    // (`POST /v1/approvals/{id}/webauthn-confirm`), not a single tap. Denying
    // always stays available, and members without a passkey are never locked
    // out.
    if decision != Decision::Deny {
        let approval = state.store.get_approval(&user.id, &id)?;
        let has_passkeys = state.config.webauthn.enabled
            && state.store.has_webauthn_credentials(&user.id)?;
        if webauthn_required_for(&state, &approval.tool, has_passkeys) {
            return Err(SeraError::Forbidden(
                "this critical approval requires passkey confirmation".into(),
            ));
        }
    }
    let result = state
        .runtime
        .handle_approval(&user.id, &id, decision)
        .await?;
    Ok(Json(json!({
        "approval_id": result.approval.id,
        "approval_state": result.approval.state,
        "action_id": result.action.id,
        "action_status": result.action.status,
        "resume_task": result.resume_task,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct EventQuery {
    /// An event id, or `latest` to start at the newest event.
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// Longest an idle stream waits before it re-checks the table, in case an
/// event was written by a path that does not wake the stream.
const EVENT_RECHECK: Duration = Duration::from_secs(1);
/// Comment frames keep proxies and mobile NATs from dropping an idle stream,
/// and let clients notice a dead one.
const EVENT_KEEP_ALIVE: Duration = Duration::from_secs(10);

/// `GET /v1/events/head`: the newest event id, so a fresh client can start
/// there instead of replaying the retained history.
pub(super) async fn events_head(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    Ok(Json(json!({"id": state.store.latest_event_id(&user.id)?})))
}

pub(super) async fn events(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    headers: HeaderMap,
    Query(query): Query<EventQuery>,
) -> Result<Sse<impl futures::Stream<Item = std::result::Result<SseEvent, Infallible>>>> {
    let last = match query.after.as_deref().map(str::trim) {
        Some("latest") | Some("head") => state.store.latest_event_id(&user.id)?,
        Some(raw) => {
            let parsed = raw
                .parse::<i64>()
                .map_err(|_| SeraError::Validation("after must be an event id or latest".into()))?;
            resume_cursor(&headers, Some(parsed))
        }
        None => resume_cursor(&headers, None),
    };
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let store = state.store.clone();
    let notifier = store.event_notifier();
    let user_id = user.id;
    let stream = futures::stream::unfold(
        (last, store, notifier, user_id),
        move |(last, store, notifier, user_id)| async move {
            loop {
                // Register before querying so a write between the query and
                // the wait still wakes this stream.
                let waiter = Arc::clone(&notifier);
                let notified = waiter.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let query_store = store.clone();
                let query_user = user_id.clone();
                let found = tokio::task::spawn_blocking(move || {
                    query_store.events_after(&query_user, last, limit)
                })
                .await;
                match found {
                    Ok(Ok(events)) if !events.is_empty() => {
                        let next = events.last().map(|event| event.id).unwrap_or(last);
                        let items = events
                            .into_iter()
                            .map(|event| {
                                Ok(SseEvent::default()
                                    .id(event.id.to_string())
                                    .event(event.kind)
                                    .data(event.payload.to_string()))
                            })
                            .collect::<Vec<_>>();
                        return Some((
                            futures::stream::iter(items),
                            (next, store, notifier, user_id),
                        ));
                    }
                    Ok(Ok(_)) => {
                        tokio::select! {
                            _ = &mut notified => {}
                            _ = tokio::time::sleep(EVENT_RECHECK) => {}
                        }
                    }
                    Ok(Err(error)) => {
                        warn!(%error, "event stream query failed");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    Err(error) => {
                        warn!(%error, "event stream query task failed");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        },
    )
    .flatten();
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(EVENT_KEEP_ALIVE)))
}

/// `?after=` wins; otherwise honor the standard SSE reconnect header.
pub(super) fn resume_cursor(headers: &HeaderMap, after: Option<i64>) -> i64 {
    after
        .or_else(|| {
            headers
                .get("last-event-id")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<i64>().ok())
        })
        .unwrap_or(0)
        .max(0)
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct AuditQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    actor: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    since: Option<String>,
}

fn build_audit_filter<'a>(
    user: &'a ActingUser,
    query: &'a AuditQuery,
    default_limit: usize,
    max_limit: usize,
) -> crate::store::AuditFilter<'a> {
    let limit = query.limit.unwrap_or(default_limit).clamp(1, max_limit);
    crate::store::AuditFilter {
        scoped_user_id: (!user.is_admin()).then_some(user.id.as_str()),
        actor: query.actor.as_deref(),
        event: query.event.as_deref(),
        tool: query.tool.as_deref(),
        q: query.q.as_deref(),
        since: query.since.as_deref(),
        limit,
    }
}

pub(super) async fn audit(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Value>> {
    // Members see only their own rows; the admin keeps the cross-user audit
    // view (spec: the admin sees everything in audit — audit rows only,
    // never another user's data).
    let filter = build_audit_filter(&user, &query, 50, 500);
    let entries = state.store.query_audit(&filter)?;
    Ok(Json(json!({"audit": entries})))
}

/// Format one CSV cell using RFC 4180 quoting and neutralizing formula-injection
/// prefixes (`=`, `+`, `-`, `@`, `\t`, `\r`) so Excel/Sheets never execute it.
pub fn csv_safe_cell(raw: &str) -> String {
    let trimmed_start = raw.trim_start();
    let needs_prefix = raw.starts_with(['=', '+', '-', '@', '\t', '\r'])
        || trimmed_start.starts_with(['=', '+', '-', '@']);
    let neutralized = if needs_prefix {
        format!("'{raw}")
    } else {
        raw.to_owned()
    };
    if neutralized.contains([',', '"', '\n', '\r']) || neutralized.starts_with('\'') {
        format!("\"{}\"", neutralized.replace('"', "\"\""))
    } else {
        neutralized
    }
}

/// `GET /v1/audit/export.csv`: stream filtered audit rows as safe CSV.
pub(super) async fn export_audit_csv(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<AuditQuery>,
) -> Result<Response> {
    let filter = build_audit_filter(&user, &query, 500, 2_000);
    let entries = state.store.query_audit(&filter)?;
    let policy = state.runtime.policy();
    let mut csv = String::from(
        "id,at,actor,event,tool,task_id,approval_id,action_id,policy_version,details\r\n",
    );
    for entry in entries {
        let details_str = match entry.details {
            Some(ref v) => {
                let raw = v.to_string();
                if policy.is_allowed(&raw) {
                    raw
                } else {
                    "[withheld by policy]".to_owned()
                }
            }
            None => String::new(),
        };
        let row = [
            csv_safe_cell(&entry.id.to_string()),
            csv_safe_cell(&entry.at.to_rfc3339()),
            csv_safe_cell(&entry.actor),
            csv_safe_cell(&entry.event),
            csv_safe_cell(entry.tool.as_deref().unwrap_or("")),
            csv_safe_cell(entry.task_id.as_deref().unwrap_or("")),
            csv_safe_cell(entry.approval_id.as_deref().unwrap_or("")),
            csv_safe_cell(entry.action_id.as_deref().unwrap_or("")),
            csv_safe_cell(entry.policy_version.as_deref().unwrap_or("")),
            csv_safe_cell(&details_str),
        ];
        csv.push_str(&row.join(","));
        csv.push_str("\r\n");
    }
    Ok((
        [
            ("content-type", "text/csv; charset=utf-8"),
            ("x-content-type-options", "nosniff"),
            (
                "content-disposition",
                "attachment; filename=\"serabot-audit.csv\"",
            ),
        ],
        Body::from(csv),
    )
        .into_response())
}

pub(super) async fn artifact(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(hash): Path<String>,
) -> Result<Response> {
    // Only artifacts produced in the acting user's own conversations.
    if !state.store.user_owns_artifact(&user.id, &hash)? {
        return Err(SeraError::NotFound("artifact".into()));
    }
    let artifact = state.artifacts.load(&hash)?;
    let filename = artifact.filename.replace(['"', '\\', '\r', '\n'], "-");
    let mime = crate::util::mime_for_filename(&artifact.filename);
    Ok((
        [
            ("content-type", mime),
            ("x-content-type-options", "nosniff"),
            (
                "content-disposition",
                &format!("attachment; filename=\"{filename}\""),
            ),
        ],
        Body::from(artifact.bytes),
    )
        .into_response())
}

pub(super) async fn approve_artifact(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(hash): Path<String>,
) -> Result<Json<Value>> {
    state.artifacts.approve(&state.store, &user.id, &hash)?;
    Ok(Json(json!({
        "artifact_hash": hash,
        "content_approved": true,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StandingGrantsQuery {
    #[serde(default)]
    limit: Option<usize>,
}

fn standing_grant_view(grant: &crate::domain::StandingGrant) -> Value {
    json!({
        "id": grant.id,
        "tool": grant.tool,
        "canonical_hash": grant.canonical_hash,
        "destination": grant.destination,
        "policy_version": grant.policy_version,
        "approval_id": grant.approval_id,
        "revoked_at": grant
            .revoked_at
            .as_ref()
            .map(|at| crate::store::to_string(*at)),
        "created_at": crate::store::to_string(grant.created_at),
        "active": grant.revoked_at.is_none(),
    })
}

/// `GET /v1/standing-grants`: hashes and destinations only — never canonical args.
pub(super) async fn list_standing_grants(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<StandingGrantsQuery>,
) -> Result<Json<Value>> {
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let grants = state
        .store
        .list_standing_grants(&user.id, limit)?
        .into_iter()
        .map(|grant| standing_grant_view(&grant))
        .collect::<Vec<_>>();
    Ok(Json(json!({ "grants": grants, "limit": limit })))
}

/// `DELETE /v1/standing-grants/{id}`: revoke one grant for the acting user.
pub(super) async fn revoke_standing_grant_endpoint(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let (grant, revoked_now) = state
        .store
        .revoke_standing_grant(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound("standing_grant".into()))?;
    if revoked_now {
        state.store.record_audit(
            &user.id,
            "standing_grant.revoked",
            Some(&grant.tool),
            None,
            Some(&grant.approval_id),
            None,
            Some(&grant.policy_version),
            Some(&json!({
                "grant_id": grant.id,
                "canonical_hash": grant.canonical_hash,
                "destination": grant.destination,
            })),
        )?;
    }
    Ok(Json(json!({ "grant": standing_grant_view(&grant) })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use axum::body::to_bytes;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    #[test]
    fn csv_safe_cell_neutralizes_formulas_and_quotes_rfc4180() {
        assert_eq!(csv_safe_cell("plain"), "plain");
        assert_eq!(csv_safe_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_safe_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_safe_cell("=CMD|'/C calc'!A0"), "\"'=CMD|'/C calc'!A0\"");
        assert_eq!(csv_safe_cell("  +1+2"), "\"'  +1+2\"");
        assert_eq!(csv_safe_cell("-2+3"), "\"'-2+3\"");
        assert_eq!(csv_safe_cell("@SUM(1,2)"), "\"'@SUM(1,2)\"");
        assert_eq!(csv_safe_cell("\t=1"), "\"'\t=1\"");
    }

    #[tokio::test]
    async fn filtered_audit_and_csv_export_are_uid_scoped_and_policy_scanned() {
        let policy = crate::policy::Policy::from_text("top_secret_leak");
        let (app, _config, store) = app_with_policy(true, policy.clone());
        let alice = store
            .create_user("sub-au-a", "aua@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-au-b", "aub@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "au-alice");
        let bob_tok = mint_for(&store, &bob.id, "au-bob");

        store
            .record_audit(
                &alice.id,
                "boundary.denied",
                Some("mail_send"),
                None,
                None,
                None,
                Some(policy.version()),
                Some(&json!({"rule_name": "=HYPERLINK(\"http://evil\",\"click\")"})),
            )
            .unwrap();
        store
            .record_audit(
                &bob.id,
                "tool.completed",
                Some("echo"),
                None,
                None,
                None,
                Some(policy.version()),
                Some(&json!({"note": "contains top_secret_leak inside"})),
            )
            .unwrap();

        // Bob tries filtering actor=alice.id — MUST stay scoped to Bob's own rows only!
        let bob_res = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                &format!("/v1/audit?actor={}&event=boundary.*", alice.id),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_res.status(), StatusCode::OK);
        assert!(
            read_json(bob_res).await["audit"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        // Alice filters event=boundary.* and exports CSV.
        let alice_res = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/audit?event=boundary.*&tool=mail_send",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(
            read_json(alice_res).await["audit"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let csv_resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/audit/export.csv?event=boundary.*",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(csv_resp.status(), StatusCode::OK);
        let ct = csv_resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with("text/csv"), "{ct}");
        let body = String::from_utf8(
            to_bytes(csv_resp.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(body.contains("boundary.denied"));
        assert!(!body.contains("top_secret_leak"));

        // Policy-blocked details in Bob's export are withheld safely.
        let bob_csv = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/audit/export.csv",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        let bob_body = String::from_utf8(
            to_bytes(bob_csv.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(bob_body.contains("[withheld by policy]"));
        assert!(!bob_body.contains("top_secret_leak"));
    }

    #[tokio::test]
    async fn overview_aggregates_uid_scoped_governance_counts_without_leaking() {
        let policy = crate::policy::Policy::empty();
        let (app, _config, store) = app_with_policy(true, policy.clone());
        let alice = store
            .create_user("sub-ov-a", "ova@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-ov-b", "ovb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "ov-alice");
        let bob_tok = mint_for(&store, &bob.id, "ov-bob");

        // Pause one routine for Alice via 3 consecutive failed runs.
        crate::scheduler::ensure_routine_schedule(
            &store,
            &alice.id,
            "morning_brief",
            "daily",
            Some("06:00"),
            chrono_tz::UTC,
            None,
            None,
        )
        .unwrap();
        for n in 1..=3 {
            let run = store
                .record_routine_run_start(&alice.id, "morning_brief")
                .unwrap();
            store
                .record_routine_run_finish(
                    &alice.id,
                    &run,
                    "failed",
                    None,
                    Some(&format!("boom {n}")),
                )
                .unwrap();
        }

        store
            .create_skill_proposal(
                &alice.id,
                "daily-triage",
                "Daily Triage",
                "Sort urgent requests",
                "# Triage\n\nSteps.",
                "Repeated pattern",
                None,
                Some("main"),
            )
            .unwrap();

        let rule = store
            .create_boundary_rule(
                &alice.id,
                &crate::boundaries::BoundaryRuleInput {
                    name: "Deny spam".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "mail_send".into(),
                    arg_contains: "spam".into(),
                    host_pattern: String::new(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();
        let _ = store.record_boundary_hit(&alice.id, &rule.id);

        store
            .upsert_custom_tool(
                &alice.id,
                &crate::store::CustomToolUpsert {
                    slug: "hello_py".into(),
                    name: "Hello Python".into(),
                    description: "Returns hello".into(),
                    kind: "python".into(),
                    config: json!({"script": "print('hi')"}),
                    parameters_schema: json!({"type": "object", "properties": {}}),
                    read_only: true,
                    enabled: true,
                },
            )
            .unwrap();

        let eval_case = store
            .create_safety_eval_case(
                &alice.id,
                &crate::store::SafetyEvalInput {
                    name: "Block delete".into(),
                    description: String::new(),
                    bot: "main".into(),
                    tool: "memory_delete".into(),
                    args: json!({"id": "m1"}),
                    destination: String::new(),
                    expected_decision: "deny".into(),
                },
            )
            .unwrap();
        store
            .record_safety_eval_result(&alice.id, &eval_case.id, false, "require_approval")
            .unwrap();
        store
            .freeze_automation(&alice.id, "Investigating upstream webhook")
            .unwrap();

        let alice_resp = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/overview", &alice_tok, None))
            .await
            .unwrap();
        assert_eq!(alice_resp.status(), StatusCode::OK);
        let ov = read_json(alice_resp).await;
        assert_eq!(ov["pending_approvals"], 0);
        assert_eq!(ov["paused_routines"].as_array().unwrap().len(), 1);
        assert_eq!(ov["paused_routines"][0]["name"], "morning_brief");
        assert_eq!(ov["paused_routines"][0]["consecutive_failures"], 3);
        assert_eq!(ov["pending_skill_proposals"], 1);
        assert_eq!(ov["active_boundaries"], 1);
        assert_eq!(ov["boundary_hits"], 1);
        assert_eq!(ov["custom_tools_enabled"], 1);
        assert_eq!(ov["automation_frozen"], true);
        assert_eq!(
            ov["automation_freeze_reason"],
            "Investigating upstream webhook"
        );
        assert_eq!(ov["pending_memory_reviews"], 0);
        assert_eq!(ov["eval_failing_count"], 1);

        // Bob must see empty / zero governance state.
        let bob_resp = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/overview", &bob_tok, None))
            .await
            .unwrap();
        assert_eq!(bob_resp.status(), StatusCode::OK);
        let bob_ov = read_json(bob_resp).await;
        assert!(bob_ov["paused_routines"].as_array().unwrap().is_empty());
        assert_eq!(bob_ov["pending_skill_proposals"], 0);
        assert_eq!(bob_ov["active_boundaries"], 0);
        assert_eq!(bob_ov["boundary_hits"], 0);
        assert_eq!(bob_ov["custom_tools_enabled"], 0);
        assert_eq!(bob_ov["automation_frozen"], false);
        assert!(bob_ov["automation_freeze_reason"].is_null());
        assert_eq!(bob_ov["pending_memory_reviews"], 0);
        assert_eq!(bob_ov["eval_failing_count"], 0);

        // Pending approvals list attaches risk_tier for UI cards.
        let task = store
            .enqueue_task(
                &alice.id,
                "chat",
                "main",
                &json!({"prompt": "hi"}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        let action = store
            .create_action(
                &alice.id,
                "mail_send",
                Some(&task.id),
                None,
                "{}",
                "h1",
                Some("dest@example.com"),
                None,
                policy.version(),
            )
            .unwrap();
        store
            .create_approval(
                &alice.id,
                &action.id,
                "mail_send",
                "Send email",
                chrono::Utc::now() + chrono::Duration::minutes(10),
            )
            .unwrap();
        let ap_resp = app
            .oneshot(request_with_token("GET", "/v1/approvals", &alice_tok, None))
            .await
            .unwrap();
        assert_eq!(ap_resp.status(), StatusCode::OK);
        let ap_json = read_json(ap_resp).await;
        assert_eq!(ap_json["approvals"][0]["risk_tier"], "critical");
    }
}
