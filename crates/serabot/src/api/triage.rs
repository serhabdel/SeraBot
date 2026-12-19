//! Unified Cross-Channel Triage Lane HTTP endpoints (Pillar 3, 0.75.4).
//!
//! Every route is UID-scoped through the `ActingUser` extension. The triage
//! lane only reads, snoozes, archives and stages reminders — it NEVER sends
//! anything; all outbound effects still route through `gateway` approvals.

use super::*;
use crate::store_triage::TriageItemInput;
use crate::triage::{self, CHANNEL_MAIL, STATUS_ARCHIVED, TRACKER_WATCHING, URGENCY_STANDARD};

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/triage", get(list_triage).post(create_triage_item))
        .route("/v1/triage/trackers", get(list_trackers))
        .route("/v1/triage/{id}/snooze", post(snooze_triage_item))
        .route("/v1/triage/{id}/archive", post(archive_triage_item))
        .route(
            "/v1/mail/messages/{uid}/wait-reply",
            post(create_wait_reply_tracker),
        )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateTriageItemRequest {
    channel: String,
    source_id: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    snippet: String,
    #[serde(default = "default_urgency")]
    urgency: String,
    #[serde(default)]
    due_at: Option<i64>,
}

fn default_urgency() -> String {
    URGENCY_STANDARD.to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SnoozeRequest {
    /// Absolute wake time (unix seconds). Takes precedence over duration.
    #[serde(default)]
    wake_at: Option<i64>,
    /// Relative snooze from now, in seconds.
    #[serde(default)]
    duration_seconds: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WaitReplyRequest {
    /// The sent message's RFC 5322 Message-ID to correlate In-Reply-To against.
    #[serde(default)]
    message_id: String,
    /// Absolute deadline (unix seconds). Takes precedence over wait_seconds.
    #[serde(default)]
    due_at: Option<i64>,
    /// Relative wait from now, in seconds (default 24h).
    #[serde(default)]
    wait_seconds: Option<i64>,
}

/// `GET /v1/triage`: the acting user's unified triage feed — every staged item
/// across mail / WhatsApp / Telegram, deterministically sorted by urgency then
/// deadline. Archived items are excluded; snoozed items hidden until they wake.
pub(super) async fn list_triage(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let now = Utc::now().timestamp();
    let items = state.store.list_triage_items(&user.id, None)?;
    let lane = triage::aggregate_triage(&items, now);
    let counts = json!({
        "critical": lane.iter().filter(|i| i.urgency == triage::URGENCY_CRITICAL).count(),
        "elevated": lane.iter().filter(|i| i.urgency == triage::URGENCY_ELEVATED).count(),
        "standard": lane.iter().filter(|i| i.urgency == triage::URGENCY_STANDARD).count(),
    });
    Ok(Json(json!({
        "items": lane,
        "counts": counts,
        "total": lane.len(),
    })))
}

/// `POST /v1/triage`: stage one triage item for the acting user (e.g. an
/// inbound email flagged by mail triage rules, or a WhatsApp thread needing a
/// reply). Staging only records the item; it never sends anything.
pub(super) async fn create_triage_item(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<CreateTriageItemRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let item = state.store.create_triage_item(
        &user.id,
        &TriageItemInput {
            channel: body.channel,
            source_id: body.source_id,
            subject: body.subject,
            snippet: body.snippet,
            urgency: body.urgency,
            due_at: body.due_at,
        },
    )?;
    state.store.record_audit(
        &user.id,
        "triage.item_created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": item.id,
            "channel": item.channel,
            "urgency": item.urgency,
        })),
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

/// `POST /v1/triage/{id}/snooze`: hide one of the acting user's triage items
/// until its wake time.
pub(super) async fn snooze_triage_item(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<SnoozeRequest>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let now = Utc::now().timestamp();
    let wake_at = body
        .wake_at
        .or_else(|| body.duration_seconds.map(|d| now + d.max(0)))
        .ok_or_else(|| {
            SeraError::Validation("snooze requires wake_at or duration_seconds".into())
        })?;
    let item = state
        .store
        .snooze_triage_item(&user.id, &id, wake_at)?
        .ok_or_else(|| SeraError::NotFound(format!("triage item {id}")))?;
    state.store.record_audit(
        &user.id,
        "triage.snoozed",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "id": item.id, "wake_at": wake_at })),
    )?;
    Ok(Json(json!({ "item": item })))
}

/// `POST /v1/triage/{id}/archive`: remove one of the acting user's triage
/// items from the active lane.
pub(super) async fn archive_triage_item(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let item = state
        .store
        .archive_triage_item(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("triage item {id}")))?;
    debug_assert_eq!(item.status, STATUS_ARCHIVED);
    state.store.record_audit(
        &user.id,
        "triage.archived",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "id": item.id })),
    )?;
    Ok(Json(json!({ "item": item })))
}

/// `POST /v1/mail/messages/{uid}/wait-reply`: start a bounded follow-up watch
/// on a sent mail message. If no correlated `In-Reply-To` arrives by `due_at`,
/// a reminder is surfaced — never auto-sent.
pub(super) async fn create_wait_reply_tracker(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(uid): Path<String>,
    Json(body): Json<WaitReplyRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let now = Utc::now().timestamp();
    let due_at = body
        .due_at
        .or_else(|| body.wait_seconds.map(|w| now + w.max(0)))
        .unwrap_or(now + 24 * 3600);
    let tracker = state.store.create_wait_reply_tracker(
        &user.id,
        CHANNEL_MAIL,
        &uid,
        &body.message_id,
        due_at,
    )?;
    state.store.record_audit(
        &user.id,
        "triage.wait_reply_created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": tracker.id,
            "source_id": tracker.source_id,
            "due_at": tracker.due_at,
        })),
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "tracker": tracker }))))
}

/// `GET /v1/triage/trackers`: list the acting user's wait-for-reply trackers.
/// With `?status=watching` (the default) only active watches are returned;
/// `?due=1` restricts to those past their deadline (reminder candidates).
pub(super) async fn list_trackers(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>> {
    let status = query
        .get("status")
        .map(String::as_str)
        .unwrap_or(TRACKER_WATCHING);
    let now = Utc::now().timestamp();
    let trackers = if query.get("due").map(String::as_str) == Some("1") {
        state.store.list_due_wait_reply_trackers(&user.id, now)?
    } else {
        state
            .store
            .list_wait_reply_trackers(&user.id, Some(status))?
    };
    Ok(Json(json!({
        "trackers": trackers,
        "total": trackers.len(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use tower::ServiceExt;

    fn setup() -> (Router, Store, String, String, String) {
        let (app, _config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let alice = store
            .create_user("sub-triage-a", "ta@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-triage-b", "tb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "triage-a");
        let bob_tok = mint_for(&store, &bob.id, "triage-b");
        (app, store, alice.id, alice_tok, bob_tok)
    }

    async fn stage_item(
        app: &Router,
        token: &str,
        channel: &str,
        urgency: &str,
        source: &str,
    ) -> String {
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/triage",
                token,
                Some(json!({
                    "channel": channel,
                    "source_id": source,
                    "subject": format!("Subject {source}"),
                    "urgency": urgency,
                })),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = read_json(resp).await;
        body["item"]["id"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn triage_feed_is_uid_scoped_and_sorted_by_urgency() {
        let (app, _store, _alice_id, alice_tok, bob_tok) = setup();

        stage_item(&app, &alice_tok, "mail", "standard", "m1").await;
        stage_item(&app, &alice_tok, "mail", "critical", "m2").await;
        stage_item(&app, &alice_tok, "whatsapp", "elevated", "w1").await;

        // Alice's feed is sorted critical -> elevated -> standard.
        let resp = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/triage", &alice_tok, None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["total"], 3);
        let items = body["items"].as_array().unwrap();
        assert_eq!(items[0]["urgency"], "critical");
        assert_eq!(items[1]["urgency"], "elevated");
        assert_eq!(items[2]["urgency"], "standard");
        assert_eq!(body["counts"]["critical"], 1);

        // Bob's feed is empty (UID isolation).
        let bob_resp = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/triage", &bob_tok, None))
            .await
            .unwrap();
        let bob_body = read_json(bob_resp).await;
        assert_eq!(bob_body["total"], 0);
    }

    #[tokio::test]
    async fn snooze_and_archive_are_uid_scoped() {
        let (app, _store, _alice_id, alice_tok, bob_tok) = setup();
        let item_id = stage_item(&app, &alice_tok, "mail", "critical", "m9").await;

        // Bob cannot snooze Alice's item.
        let bob_snooze = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/triage/{item_id}/snooze"),
                &bob_tok,
                Some(json!({ "duration_seconds": 3600 })),
            ))
            .await
            .unwrap();
        assert_eq!(bob_snooze.status(), StatusCode::NOT_FOUND);

        // Alice snoozes; the item leaves the active lane until it wakes.
        let snooze = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/triage/{item_id}/snooze"),
                &alice_tok,
                Some(json!({ "duration_seconds": 3600 })),
            ))
            .await
            .unwrap();
        assert_eq!(snooze.status(), StatusCode::OK);
        let feed = read_json(
            app.clone()
                .oneshot(request_with_token("GET", "/v1/triage", &alice_tok, None))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(feed["total"], 0, "snoozed item hidden from the lane");

        // Alice archives it; it stays out of the lane even after wake time.
        let archive = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/triage/{item_id}/archive"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(archive.status(), StatusCode::OK);
        let body = read_json(archive).await;
        assert_eq!(body["item"]["status"], STATUS_ARCHIVED);

        // Bob cannot archive Alice's item either.
        let other = stage_item(&app, &alice_tok, "mail", "standard", "m10").await;
        let bob_archive = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/triage/{other}/archive"),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_archive.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn wait_reply_tracker_create_and_list_is_uid_scoped() {
        let (app, _store, _alice_id, alice_tok, bob_tok) = setup();

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/mail/messages/42/wait-reply",
                &alice_tok,
                Some(json!({ "message_id": "<m42@example.org>", "wait_seconds": 60 })),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = read_json(resp).await;
        assert_eq!(body["tracker"]["status"], "watching");
        assert_eq!(body["tracker"]["source_id"], "42");

        // Alice sees her tracker; Bob sees none.
        let alice_list = read_json(
            app.clone()
                .oneshot(request_with_token(
                    "GET",
                    "/v1/triage/trackers",
                    &alice_tok,
                    None,
                ))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(alice_list["total"], 1);

        let bob_list = read_json(
            app.clone()
                .oneshot(request_with_token(
                    "GET",
                    "/v1/triage/trackers",
                    &bob_tok,
                    None,
                ))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(bob_list["total"], 0);
    }

    #[tokio::test]
    async fn snooze_requires_a_wake_time() {
        let (app, _store, _alice_id, alice_tok, _bob_tok) = setup();
        let item_id = stage_item(&app, &alice_tok, "mail", "standard", "m11").await;
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/triage/{item_id}/snooze"),
                &alice_tok,
                Some(json!({})),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
