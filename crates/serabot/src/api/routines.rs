//! Scheduled routines: list (0.29.0 Wave A1) and per-user CRUD (0.30.0 Wave B1).

use super::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PutRoutineRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    days: Option<Vec<String>>,
    #[serde(default)]
    interval_minutes: Option<i64>,
    #[serde(default)]
    bot: Option<String>,
}

fn validate_routine_text(
    field: &str,
    value: &str,
    max_len: usize,
    allow_multiline: bool,
) -> Result<()> {
    let bad_ctrl = value
        .chars()
        .any(|c| c.is_control() && !(allow_multiline && (c == '\n' || c == '\t')));
    if value.chars().count() > max_len || bad_ctrl {
        return Err(SeraError::Validation(format!(
            "{field} must be at most {max_len} characters with no invalid control characters"
        )));
    }
    Ok(())
}

/// `GET /v1/routines`: name, enabled, next run, last run date and config.
pub(super) async fn list_routines(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let routines = state.store.list_routines(&user.id)?;
    let automation = state.store.get_automation_state(&user.id)?;
    Ok(Json(
        json!({"routines": routines, "automation": automation}),
    ))
}

/// `PUT /v1/routines/{name}`: enable/disable and set schedule/metadata/bot.
pub(super) async fn put_routine(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(name): Path<String>,
    Json(body): Json<PutRoutineRequest>,
) -> Result<Json<Value>> {
    if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(SeraError::Validation("invalid routine name".into()));
    }
    let kind = crate::config::classify_member_routine(&name)?;
    if body.enabled.is_none()
        && body.time.is_none()
        && body.timezone.is_none()
        && body.label.is_none()
        && body.prompt.is_none()
        && body.kind.is_none()
        && body.days.is_none()
        && body.interval_minutes.is_none()
        && body.bot.is_none()
    {
        return Err(SeraError::Validation("no routine fields to update".into()));
    }
    if let Some(label) = body.label.as_deref() {
        validate_routine_text("label", label, 240, false)?;
        state.runtime.scan_owner_output(&user.id, label)?;
    }
    if let Some(prompt) = body.prompt.as_deref() {
        validate_routine_text("prompt", prompt, 2000, true)?;
        state.runtime.scan_owner_output(&user.id, prompt)?;
    }
    if let Some(bot) = body.bot.as_deref() {
        let trimmed = bot.trim();
        if !trimmed.is_empty() {
            if !safe_bot_label(trimmed) {
                return Err(SeraError::Validation("invalid bot id".into()));
            }
            let configured = state.runtime.fleet().configured(&user.id)?;
            if !configured.iter().any(|entry| entry.id == trimmed) {
                return Err(SeraError::Validation(format!("unknown bot: {trimmed}")));
            }
        }
    }

    let existing_list = state.store.list_routines(&user.id)?;
    let existing = existing_list.iter().find(|row| row.name == name);
    let exists = existing.is_some();

    if matches!(kind, crate::config::MemberRoutineKind::Custom(_)) && !exists {
        let custom_count = existing_list
            .iter()
            .filter(|row| row.name.starts_with("custom_"))
            .count();
        if custom_count >= crate::config::MAX_MEMBER_CUSTOM_ROUTINES {
            return Err(SeraError::Validation(format!(
                "at most {} custom routines allowed",
                crate::config::MAX_MEMBER_CUSTOM_ROUTINES
            )));
        }
        if body
            .prompt
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            return Err(SeraError::Validation(
                "custom routine requires a non-empty prompt".into(),
            ));
        }
    }

    let default_time = match &kind {
        crate::config::MemberRoutineKind::Brief => state.config.schedule.brief_time.clone(),
        crate::config::MemberRoutineKind::Watch(index) => {
            crate::config::default_watch_time(&state.config.schedule, *index)
        }
        crate::config::MemberRoutineKind::Custom(_) => state.config.schedule.brief_time.clone(),
    };
    let existing_time = existing
        .and_then(|r| r.config.get("time"))
        .and_then(Value::as_str);
    let time = body
        .time
        .as_deref()
        .or(existing_time)
        .unwrap_or(default_time.as_str());
    let existing_tz = existing
        .and_then(|r| r.config.get("timezone"))
        .and_then(Value::as_str);
    let tz_name = body
        .timezone
        .as_deref()
        .or(existing_tz)
        .unwrap_or(state.config.schedule.timezone.as_str());
    let tz: chrono_tz::Tz = tz_name
        .parse()
        .map_err(|_| SeraError::Validation(format!("invalid timezone: {tz_name:?}")))?;

    let existing_days: Option<Vec<String>> = existing
        .and_then(|r| r.config.get("days"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        });
    let existing_interval = existing
        .and_then(|r| r.config.get("interval_minutes"))
        .and_then(Value::as_i64);
    let existing_kind = existing.map(|r| r.kind.as_str()).unwrap_or("daily");
    let sched_kind = body.kind.as_deref().unwrap_or(existing_kind);
    let days_ref = body.days.as_deref().or(existing_days.as_deref());
    let interval_val = body.interval_minutes.or(existing_interval);

    let schedule_change = body.time.is_some()
        || body.timezone.is_some()
        || body.kind.is_some()
        || body.days.is_some()
        || body.interval_minutes.is_some();
    let metadata_change = body.label.is_some() || body.prompt.is_some() || body.bot.is_some();
    if schedule_change || ((body.enabled == Some(true) || metadata_change) && !exists) {
        crate::scheduler::ensure_routine_schedule(
            &state.store,
            &user.id,
            &name,
            sched_kind,
            Some(time),
            tz,
            days_ref,
            interval_val,
        )?;
    }
    if metadata_change {
        state.store.update_routine_custom_fields(
            &user.id,
            &name,
            body.label.as_deref(),
            body.prompt.as_deref(),
            body.bot.as_deref(),
        )?;
    }
    if let Some(enabled) = body.enabled {
        if !enabled && !exists && !schedule_change && !metadata_change {
            return Err(SeraError::NotFound(format!("routine {name}")));
        }
        if enabled || exists || schedule_change || metadata_change {
            crate::scheduler::set_routine_enabled(&state.store, &user.id, &name, enabled)?;
        }
    }

    let routine = state
        .store
        .list_routines(&user.id)?
        .into_iter()
        .find(|row| row.name == name)
        .ok_or_else(|| SeraError::NotFound(format!("routine {name}")))?;
    state.store.record_audit(
        &user.id,
        "routine.updated",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"name": name, "enabled": routine.enabled})),
    )?;
    Ok(Json(json!({"routine": routine})))
}

/// `DELETE /v1/routines/{name}`: remove the caller's schedule for one member
/// routine. A removed routine is scheduled again with `PUT` (enabled or time).
pub(super) async fn delete_routine(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(name): Path<String>,
) -> Result<Json<Value>> {
    crate::config::classify_member_routine(&name)?;
    if !state.store.delete_routine(&user.id, &name)? {
        return Err(SeraError::NotFound(format!("routine {name}")));
    }
    state.store.record_audit(
        &user.id,
        "routine.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"name": name})),
    )?;
    Ok(Json(json!({"deleted": name})))
}

/// `POST /v1/routines/{name}/run`: run one routine now, the same as `/brief`
/// or `/watch` in chat. `morning_brief` queues a brief; a watch slot queues a
/// check of the caller's sources; `custom_*` queues a custom routine prompt run.
pub(super) async fn run_routine(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(name): Path<String>,
) -> Result<Json<Value>> {
    if state.store.get_automation_state(&user.id)?.frozen {
        return Err(SeraError::InvalidState(
            "automation is frozen; resume automation before running routines".into(),
        ));
    }
    let kind = crate::config::classify_member_routine(&name)?;
    let row = state
        .store
        .list_routines(&user.id)?
        .into_iter()
        .find(|r| r.name == name)
        .ok_or_else(|| SeraError::NotFound(format!("routine {name}")))?;
    let (task_kind, target_bot) = match kind {
        crate::config::MemberRoutineKind::Brief => ("brief", "watcher".to_owned()),
        crate::config::MemberRoutineKind::Watch(_) => ("watch", "watcher".to_owned()),
        crate::config::MemberRoutineKind::Custom(_) => {
            let bot = row
                .config
                .get("bot")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(crate::orchestration::ORCHESTRATOR_BOT)
                .to_owned();
            ("custom_routine", bot)
        }
    };
    let conversation_id = state.store.default_scheduled_conversation_id(&user.id)?;
    let task = state.store.enqueue_task_with_quota(
        &user.id,
        task_kind,
        &target_bot,
        &serde_json::to_value(crate::runtime::ScheduledPayload {
            conversation_id,
            user_id: user.id.clone(),
            routine_name: Some(name.clone()),
            fallback_route: None,
        })?,
        5,
        chrono::Utc::now(),
        state.config.users.tasks_per_user_per_day,
    )?;
    state.store.record_audit(
        &user.id,
        "routine.run_now",
        None,
        Some(&task.id),
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"name": name, "kind": task_kind})),
    )?;
    Ok(Json(json!({"task_id": task.id, "kind": task_kind})))
}

/// `GET /v1/routines/{name}/runs`: recent execution history for one routine.
pub(super) async fn list_routine_runs(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(name): Path<String>,
) -> Result<Json<Value>> {
    crate::config::classify_member_routine(&name)?;
    let runs = state.store.list_routine_runs(&user.id, &name, 50)?;
    Ok(Json(json!({"runs": runs})))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FreezeAutomationRequest {
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /v1/automation/freeze`: emergency pause of all enabled scheduled routines
/// for the caller while preserving failure-guard pause state (`0.75.3`).
pub(super) async fn freeze_automation(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    body: Option<Json<FreezeAutomationRequest>>,
) -> Result<Json<Value>> {
    let reason_raw = body.and_then(|Json(req)| req.reason).unwrap_or_default();
    let reason = reason_raw.trim();
    if !reason.is_empty() {
        validate_routine_text("reason", reason, 500, false)?;
        state.runtime.gateway().scan_egress(&user.id, reason)?;
    }
    let automation = state.store.freeze_automation(&user.id, reason)?;
    state.store.record_audit(
        &user.id,
        "automation.frozen",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "reason": automation.freeze_reason,
            "frozen_routines": automation.frozen_routines.len(),
        })),
    )?;
    let _ = state.store.append_event(
        &user.id,
        "automation.frozen",
        &json!({
            "frozen_at": automation.frozen_at,
            "reason": automation.freeze_reason,
            "frozen_routines": automation.frozen_routines,
        }),
    );
    Ok(Json(json!({"automation": automation})))
}

/// `POST /v1/automation/thaw`: resume scheduled routines paused by [`freeze_automation`]
/// (never re-enabling failure-guard paused routines), `0.75.3`.
pub(super) async fn thaw_automation(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let automation = state.store.thaw_automation(&user.id)?;
    state.store.record_audit(
        &user.id,
        "automation.thawed",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        None,
    )?;
    let _ = state.store.append_event(
        &user.id,
        "automation.thawed",
        &json!({"updated_at": automation.updated_at}),
    );
    Ok(Json(json!({"automation": automation})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app, read_json, request_with_token};
    use axum::http::StatusCode;
    use tower::ServiceExt;

    const ADMIN_TOKEN: &str = "test-token-that-is-long-enough-123";

    #[tokio::test]
    async fn custom_routine_crud_validation_and_run_enqueues_custom_routine() {
        let (app, _config, store) = app();

        // Invalid custom routine without prompt is rejected.
        let bad = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/routines/custom_digest",
                ADMIN_TOKEN,
                Some(json!({"kind": "daily", "time": "09:00"})),
            ))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Unknown bot is rejected.
        let bad_bot = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/routines/custom_digest",
                ADMIN_TOKEN,
                Some(json!({
                    "kind": "weekly",
                    "time": "09:00",
                    "days": ["mon", "thu"],
                    "label": "Digest",
                    "prompt": "Line 1\nLine 2",
                    "bot": "nonexistent_bot"
                })),
            ))
            .await
            .unwrap();
        assert_eq!(bad_bot.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Create custom routine targeting main with weekly schedule and multiline prompt.
        let created = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/routines/custom_digest",
                ADMIN_TOKEN,
                Some(json!({
                    "kind": "weekly",
                    "time": "09:00",
                    "timezone": "UTC",
                    "days": ["mon", "thu"],
                    "label": "Digest",
                    "prompt": "Line 1\nLine 2",
                    "bot": "main"
                })),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK);
        let created_json = read_json(created).await;
        assert_eq!(created_json["routine"]["name"], "custom_digest");
        assert_eq!(created_json["routine"]["kind"], "weekly");
        assert_eq!(created_json["routine"]["config"]["bot"], "main");
        assert_eq!(
            created_json["routine"]["config"]["days"],
            json!(["mon", "thu"])
        );

        // Running custom_digest enqueues custom_routine with routine_name in payload.
        let run = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/routines/custom_digest/run",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(run.status(), StatusCode::OK);
        let run_json = read_json(run).await;
        assert_eq!(run_json["kind"], "custom_routine");
        let task_id = run_json["task_id"].as_str().unwrap();
        let owner = store.admin_user_id().unwrap();
        let task = store.get_task(&owner, task_id).unwrap();
        assert_eq!(task.kind, "custom_routine");
        assert_eq!(task.payload["routine_name"], "custom_digest");

        // Deleting removes it cleanly.
        let del = app
            .oneshot(request_with_token(
                "DELETE",
                "/v1/routines/custom_digest",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn automation_freeze_thaw_is_uid_scoped_blocks_runs_and_audits() {
        let (app, _config, store) = app();
        let owner = store.admin_user_id().unwrap();
        let member = store
            .create_user("sub-freeze-member", "member@example.com", "Member")
            .unwrap();
        let member_tok = crate::api::tests::mint_for(&store, &member.id, "freeze-member");

        // Enable one routine for owner and one for member.
        crate::scheduler::ensure_routine_schedule(
            &store,
            &owner,
            "custom_owner",
            "daily",
            Some("09:00"),
            chrono_tz::UTC,
            None,
            None,
        )
        .unwrap();
        store
            .update_routine_custom_fields(&owner, "custom_owner", None, Some("Owner run"), None)
            .unwrap();
        crate::scheduler::ensure_routine_schedule(
            &store,
            &member.id,
            "custom_member",
            "daily",
            Some("09:00"),
            chrono_tz::UTC,
            None,
            None,
        )
        .unwrap();
        store
            .update_routine_custom_fields(
                &member.id,
                "custom_member",
                None,
                Some("Member run"),
                None,
            )
            .unwrap();

        // Freeze owner only.
        let frozen_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/automation/freeze",
                ADMIN_TOKEN,
                Some(json!({"reason": "Maintenance pause"})),
            ))
            .await
            .unwrap();
        assert_eq!(frozen_resp.status(), StatusCode::OK);
        let frozen_json = read_json(frozen_resp).await;
        assert_eq!(frozen_json["automation"]["frozen"], true);
        assert_eq!(
            frozen_json["automation"]["freeze_reason"],
            "Maintenance pause"
        );
        assert_eq!(
            frozen_json["automation"]["frozen_routines"],
            json!(["custom_owner"])
        );

        // Owner's run_routine fails while frozen; member's still succeeds.
        let blocked = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/routines/custom_owner/run",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::CONFLICT);
        let member_ok = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/routines/custom_member/run",
                &member_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(member_ok.status(), StatusCode::OK);

        // Thaw owner and verify restoration + audit/SSE events.
        let thawed_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/automation/thaw",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(thawed_resp.status(), StatusCode::OK);
        let thawed_json = read_json(thawed_resp).await;
        assert_eq!(thawed_json["automation"]["frozen"], false);
        assert!(
            store
                .list_routines(&owner)
                .unwrap()
                .into_iter()
                .find(|r| r.name == "custom_owner")
                .unwrap()
                .enabled
        );
        let events = store.events_after(&owner, 0, 50).unwrap();
        assert!(events.iter().any(|e| e.kind == "automation.frozen"));
        assert!(events.iter().any(|e| e.kind == "automation.thawed"));
    }
}
