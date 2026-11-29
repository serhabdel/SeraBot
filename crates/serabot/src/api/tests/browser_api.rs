//! Owner browser API: auth, per-user isolation and the controller flow, with a
//! fake session backend (no Chromium).

use std::time::Duration;

use super::*;
use crate::browser::testing::{FakeLauncher, manager_with_base};
use crate::browser::{BrowserManager, Controller};
use crate::browser::{ChooserInfo, DialogInfo, DownloadOffer};

struct Rig {
    app: Router,
    manager: Arc<BrowserManager>,
    launcher: Arc<FakeLauncher>,
    admin_id: String,
    member_id: String,
    member_token: String,
    base: std::path::PathBuf,
    store: Store,
}

fn rig(with_browser: bool) -> Rig {
    rig_with(with_browser, Policy::empty())
}

fn rig_with(with_browser: bool, policy: Policy) -> Rig {
    let base = std::env::temp_dir().join(format!("serabot-bapi-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let (manager, launcher) = manager_with_base(4, Duration::from_secs(600), base.clone());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(std::path::Path::to_path_buf)
        .unwrap();
    let (app, _, store) = app_with_stack(
        true,
        policy,
        root,
        vec![
            test_bot("main", crate::orchestration::BotRole::Orchestrator),
            test_bot("notes", crate::orchestration::BotRole::Specialist),
        ],
        None,
        None,
        with_browser.then(|| manager.clone()),
        None,
    );
    let (member, member_token) = member_with_session(&store);
    Rig {
        app,
        manager,
        launcher,
        admin_id: admin(&store),
        member_id: member.id,
        member_token,
        base,
        store,
    }
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>, HeaderMap) {
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, bytes, headers)
}

fn admin_req(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    request(app, method, uri, true, body)
}

fn member_req(rig: &Rig, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    request_with_token(method, uri, &rig.member_token, body)
}

#[tokio::test]
async fn every_route_requires_auth() {
    let rig = rig(true);
    for (method, uri) in [
        ("GET", "/v1/browser"),
        ("GET", "/v1/browser/screenshot"),
        ("POST", "/v1/browser/takeover"),
        ("POST", "/v1/browser/handback"),
        ("POST", "/v1/browser/input"),
        ("POST", "/v1/browser/close"),
    ] {
        let (status, _, _) = send(&rig.app, request(&rig.app, method, uri, false, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn status_is_inactive_without_a_session_or_when_disabled() {
    for enabled in [true, false] {
        let rig = rig(enabled);
        let (status, body, _) =
            send(&rig.app, admin_req(&rig.app, "GET", "/v1/browser", None)).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["active"], false);
        assert_eq!(value["controller"], "bot");
        assert!(value.get("url").is_none());
        let (status, _, _) = send(
            &rig.app,
            admin_req(&rig.app, "GET", "/v1/browser/screenshot", None),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn sessions_and_screenshots_are_isolated_per_user() {
    let rig = rig(true);
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "default", true, None)
            .await
            .unwrap(),
    );
    // The member has no session even though the admin does.
    let (status, body, _) = send(&rig.app, member_req(&rig, "GET", "/v1/browser", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["active"],
        false
    );
    let (status, _, _) = send(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/screenshot", None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    drop(
        rig.manager
            .bot_lease(&rig.member_id, "default", true, None)
            .await
            .unwrap(),
    );
    let (status, admin_shot, headers) = send(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/screenshot", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(&admin_shot[..2], &[0xff, 0xd8]);
    assert!(admin_shot.len() <= 512 * 1024);
    let (_, member_shot, _) = send(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/screenshot", None),
    )
    .await;
    assert!(admin_shot.ends_with(rig.admin_id.as_bytes()));
    assert!(member_shot.ends_with(rig.member_id.as_bytes()));

    // Member takeover does not touch the admin's session.
    let (status, body, _) = send(
        &rig.app,
        member_req(&rig, "POST", "/v1/browser/takeover", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["controller"],
        "user"
    );
    assert_eq!(
        rig.manager.info(&rig.admin_id, "default").await.controller,
        Controller::Bot
    );
    // Member closing leaves the admin's session open.
    let (_, body, _) = send(
        &rig.app,
        member_req(&rig, "POST", "/v1/browser/close", None),
    )
    .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["closed"],
        true
    );
    assert!(rig.manager.info(&rig.admin_id, "default").await.active);
    assert!(!rig.manager.info(&rig.member_id, "default").await.active);
}

#[tokio::test]
async fn takeover_input_handback_flow() {
    let rig = rig(true);
    // Nothing to take over yet.
    let (status, _, _) = send(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/takeover", None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "default", true, None)
            .await
            .unwrap(),
    );

    // Input is refused while the bot is in control.
    let click = json!({"type": "click", "x": 10, "y": 20});
    let (status, _, _) = send(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/input", Some(click.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _, _) = send(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/takeover", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for body in [
        click,
        json!({"type": "text", "text": "hello"}),
        json!({"type": "key", "key": "Enter"}),
        json!({"type": "scroll", "dy": 120}),
        json!({"type": "navigate", "url": "https://93.184.216.34/"}),
    ] {
        let (status, _, _) = send(
            &rig.app,
            admin_req(&rig.app, "POST", "/v1/browser/input", Some(body.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let calls = rig.launcher.calls_for(&rig.admin_id);
    for expected in [
        "click_at 10 20",
        "insert hello",
        "press Enter",
        "scroll 120",
        "navigate https://93.184.216.34/",
    ] {
        assert!(
            calls.contains(&expected.to_string()),
            "{expected}: {calls:?}"
        );
    }

    // Invalid inputs are rejected before reaching the browser.
    let before = rig.launcher.calls_for(&rig.admin_id).len();
    for body in [
        json!({"type": "click", "x": -1, "y": 0}),
        json!({"type": "click", "x": 1, "y": 99999}),
        json!({"type": "text", "text": ""}),
        json!({"type": "key", "key": "Control+Alt+Delete"}),
        json!({"type": "scroll", "dy": 1e9}),
        json!({"type": "navigate", "url": "http://169.254.169.254/latest"}),
        json!({"type": "navigate", "url": "http://localhost:9222/"}),
        json!({"type": "navigate", "url": "file:///etc/passwd"}),
        json!({"type": "warp"}),
        json!({"type": "click", "x": 1, "y": 1, "extra": true}),
    ] {
        let (status, _, _) = send(
            &rig.app,
            admin_req(&rig.app, "POST", "/v1/browser/input", Some(body.clone())),
        )
        .await;
        assert!(
            status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST,
            "{body}: {status}"
        );
    }
    assert_eq!(rig.launcher.calls_for(&rig.admin_id).len(), before);

    // The bot is locked out until hand back.
    assert!(
        rig.manager
            .bot_lease(&rig.admin_id, "default", false, None)
            .await
            .is_err()
    );
    let (status, body, _) = send(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/handback", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["controller"],
        "bot"
    );
    assert!(
        rig.manager
            .bot_lease(&rig.admin_id, "default", false, None)
            .await
            .is_ok()
    );
    let (status, _, _) = send(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/input",
            Some(json!({"type": "key", "key": "Tab"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn mutating_routes_report_not_found_when_disabled() {
    let rig = rig(false);
    for uri in [
        "/v1/browser/takeover",
        "/v1/browser/handback",
        "/v1/browser/close",
    ] {
        let (status, _, _) = send(&rig.app, admin_req(&rig.app, "POST", uri, None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

// ---- 0.16: profiles, per-profile sessions, aliases, bot settings ----

fn json_of(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

async fn call(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let (status, body, _) = send(app, req).await;
    (status, json_of(&body))
}

fn profile_ids(list: &Value) -> Vec<String> {
    list["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn new_routes_require_auth() {
    let rig = rig(true);
    for (method, uri) in [
        ("GET", "/v1/browser/sessions"),
        ("GET", "/v1/browser/sessions/default/screenshot"),
        ("POST", "/v1/browser/sessions/default/takeover"),
        ("POST", "/v1/browser/sessions/default/handback"),
        ("POST", "/v1/browser/sessions/default/input"),
        ("POST", "/v1/browser/sessions/default/close"),
        ("GET", "/v1/browser/profiles"),
        ("POST", "/v1/browser/profiles"),
        ("PUT", "/v1/browser/profiles/default"),
        ("DELETE", "/v1/browser/profiles/work"),
    ] {
        let (status, _, _) = send(&rig.app, request(&rig.app, method, uri, false, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn profiles_crud_validation_and_per_user_isolation() {
    let rig = rig(true);
    let (status, list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/profiles", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let default = &list["profiles"][0];
    assert_eq!(default["id"], "default");
    assert_eq!(default["is_default"], true);
    // Bots without an assignment count toward the default profile.
    assert_eq!(default["bots"], json!(["main", "notes"]));
    assert!(default["created_at"].is_string());

    let (status, created) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work Login"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["id"], "work-login");
    assert_eq!(created["name"], "Work Login");
    assert_eq!(created["is_default"], false);
    assert_eq!(created["bots"], json!([]));
    assert!(created.get("last_used_at").is_none());

    // The member sees only their own default; the admin's profile is invisible.
    let (_, member_list) = call(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/profiles", None),
    )
    .await;
    assert_eq!(profile_ids(&member_list), vec!["default"]);
    for (method, uri, body) in [
        (
            "PUT",
            "/v1/browser/profiles/work-login",
            Some(json!({"name": "stolen"})),
        ),
        ("DELETE", "/v1/browser/profiles/work-login", None),
    ] {
        let (status, _) = call(&rig.app, member_req(&rig, method, uri, body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
    let (_, admin_list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/profiles", None),
    )
    .await;
    assert_eq!(profile_ids(&admin_list), vec!["default", "work-login"]);
    assert_eq!(admin_list["profiles"][1]["name"], "Work Login");

    // Rename keeps the id.
    let (status, renamed) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/browser/profiles/work-login",
            Some(json!({"name": "Office"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["id"], "work-login");
    assert_eq!(renamed["name"], "Office");

    // Validation: empty, too long, unknown fields; malformed ids are 404.
    for body in [
        json!({"name": "  "}),
        json!({"name": "x".repeat(49)}),
        json!({"name": "a", "id": "b"}),
    ] {
        let (status, _) = call(
            &rig.app,
            admin_req(&rig.app, "POST", "/v1/browser/profiles", Some(body)),
        )
        .await;
        assert!(
            status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST,
            "{status}"
        );
    }
    let (status, _) = call(
        &rig.app,
        admin_req(&rig.app, "DELETE", "/v1/browser/profiles/NOPE", None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // At most eight, `default` included.
    for n in 0..6 {
        let (status, _) = call(
            &rig.app,
            admin_req(
                &rig.app,
                "POST",
                "/v1/browser/profiles",
                Some(json!({"name": format!("extra {n}")})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "one too many"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The member's quota is their own.
    let (status, _) = call(
        &rig.app,
        member_req(
            &rig,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "mine"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn sessions_list_and_per_profile_routes_are_isolated() {
    let rig = rig(true);
    call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work"})),
        ),
    )
    .await;
    let driver = crate::browser::Driver {
        bot: "notes",
        conversation_id: Some("conv-1"),
    };
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "work", true, Some(driver))
            .await
            .unwrap(),
    );

    let (status, list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/sessions", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sessions = list["sessions"].as_array().unwrap();
    assert!(list["idle_timeout_secs"].as_u64().is_some());
    let helpers = list["signin_helpers"].as_array().unwrap();
    assert!(!helpers.is_empty());
    assert_eq!(helpers[0]["provider"], "google");
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["id"], "default");
    assert_eq!(sessions[0]["profile_name"], "Default");
    assert_eq!(sessions[0]["active"], false);
    assert_eq!(sessions[0]["controller"], "bot");
    assert!(sessions[0]["updated_at"].is_string());
    assert_eq!(sessions[1]["id"], "work");
    assert_eq!(sessions[1]["profile_name"], "Work");
    assert_eq!(sessions[1]["active"], true);
    assert_eq!(sessions[1]["controller"], "bot");
    assert_eq!(sessions[1]["bot"], "notes");
    assert_eq!(sessions[1]["conversation_id"], "conv-1");
    assert_eq!(sessions[1]["url"], "about:blank");
    assert!(sessions[1]["title"].is_string());

    // The member's list has no trace of the admin's profile or session.
    let (_, member_list) = call(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/sessions", None),
    )
    .await;
    let member_sessions = member_list["sessions"].as_array().unwrap();
    assert_eq!(member_sessions.len(), 1);
    assert_eq!(member_sessions[0]["id"], "default");
    assert_eq!(member_sessions[0]["active"], false);
    for (method, uri) in [
        ("GET", "/v1/browser/sessions/work/screenshot"),
        ("POST", "/v1/browser/sessions/work/takeover"),
        ("POST", "/v1/browser/sessions/work/handback"),
        ("POST", "/v1/browser/sessions/work/close"),
    ] {
        let (status, _) = call(&rig.app, member_req(&rig, method, uri, None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
    // Even with a same-named profile of their own the member has no session,
    // and closing theirs does not touch the admin's.
    call(
        &rig.app,
        member_req(
            &rig,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work"})),
        ),
    )
    .await;
    let (status, _) = call(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/sessions/work/screenshot", None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, closed) = call(
        &rig.app,
        member_req(&rig, "POST", "/v1/browser/sessions/work/close", None),
    )
    .await;
    assert_eq!(
        (status, closed["closed"].as_bool()),
        (StatusCode::OK, Some(false))
    );
    assert!(rig.manager.info(&rig.admin_id, "work").await.active);

    // The work screenshot is the work Chrome, not the default one.
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "default", true, None)
            .await
            .unwrap(),
    );
    let (status, shot, headers) = send(
        &rig.app,
        admin_req(
            &rig.app,
            "GET",
            "/v1/browser/sessions/work/screenshot",
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert!(shot.ends_with(format!("{}/work", rig.admin_id).as_bytes()));
    let (_, default_shot, _) = send(
        &rig.app,
        admin_req(
            &rig.app,
            "GET",
            "/v1/browser/sessions/default/screenshot",
            None,
        ),
    )
    .await;
    assert!(default_shot.ends_with(rig.admin_id.as_bytes()));

    // Takeover, input and handback on one profile leave the other alone.
    let (status, _) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/sessions/work/input",
            Some(json!({"type": "key", "key": "Tab"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/sessions/work/takeover", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["controller"], "user");
    assert_eq!(
        rig.manager.info(&rig.admin_id, "default").await.controller,
        Controller::Bot
    );
    let (status, _) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/sessions/work/input",
            Some(json!({"type": "click", "x": 5, "y": 6})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        rig.launcher
            .calls_for_profile(&rig.admin_id, "work")
            .contains(&"click_at 5 6".to_owned())
    );
    assert!(
        !rig.launcher
            .calls_for_profile(&rig.admin_id, "default")
            .contains(&"click_at 5 6".to_owned())
    );
    let (_, list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/sessions", None),
    )
    .await;
    assert_eq!(list["sessions"][1]["controller"], "user");
    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/sessions/work/handback", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["controller"], "bot");
    let (status, closed) = call(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/sessions/work/close", None),
    )
    .await;
    assert_eq!(
        (status, closed["closed"].as_bool()),
        (StatusCode::OK, Some(true))
    );
    assert!(!rig.manager.info(&rig.admin_id, "work").await.active);
    assert!(rig.manager.info(&rig.admin_id, "default").await.active);
}

#[tokio::test]
async fn legacy_routes_are_default_profile_aliases() {
    let rig = rig(true);
    call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work"})),
        ),
    )
    .await;
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "default", true, None)
            .await
            .unwrap(),
    );
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "work", true, None)
            .await
            .unwrap(),
    );

    let (_, status_body) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/browser", None)).await;
    assert_eq!(status_body["active"], true);
    let (_, shot, _) = send(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/screenshot", None),
    )
    .await;
    assert!(
        shot.ends_with(rig.admin_id.as_bytes()),
        "default Chrome, not work"
    );
    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/takeover", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["controller"], "user");
    assert_eq!(
        rig.manager.info(&rig.admin_id, "default").await.controller,
        Controller::User
    );
    assert_eq!(
        rig.manager.info(&rig.admin_id, "work").await.controller,
        Controller::Bot
    );
    let (status, _) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/input",
            Some(json!({"type": "scroll", "dy": 10})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        rig.launcher
            .calls_for_profile(&rig.admin_id, "default")
            .contains(&"scroll 10".to_owned())
    );
    assert!(
        rig.launcher
            .calls_for_profile(&rig.admin_id, "work")
            .is_empty()
    );
    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/handback", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["controller"], "bot");
    let (_, closed) = call(
        &rig.app,
        admin_req(&rig.app, "POST", "/v1/browser/close", None),
    )
    .await;
    assert_eq!(closed["closed"], true);
    assert!(!rig.manager.info(&rig.admin_id, "default").await.active);
    assert!(rig.manager.info(&rig.admin_id, "work").await.active);
    // The status alias of an inactive default is inactive even while work runs.
    let (_, status_body) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/browser", None)).await;
    assert_eq!(status_body["active"], false);
}

#[tokio::test]
async fn deleting_a_profile_closes_it_removes_data_and_reassigns_bots() {
    let rig = rig(true);
    call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work"})),
        ),
    )
    .await;
    call(
        &rig.app,
        member_req(
            &rig,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work"})),
        ),
    )
    .await;
    let (status, put) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"browser_profile": "work"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{put}");
    assert_eq!(put["bot"]["browser_profile"], "work");
    let (_, detail) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["browser_profile"], "work");
    let (_, list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/profiles", None),
    )
    .await;
    assert_eq!(list["profiles"][0]["bots"], json!(["main"]));
    assert_eq!(list["profiles"][1]["bots"], json!(["notes"]));

    let mine = rig.base.join(&rig.admin_id).join("work");
    let default_dir = rig.base.join(&rig.admin_id).join("default");
    let members = rig.base.join(&rig.member_id).join("work");
    for dir in [&mine, &default_dir, &members] {
        std::fs::create_dir_all(dir.join("Default")).unwrap();
        std::fs::write(dir.join("Default").join("Cookies"), b"x").unwrap();
    }
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "work", true, None)
            .await
            .unwrap(),
    );

    let (status, deleted) = call(
        &rig.app,
        admin_req(&rig.app, "DELETE", "/v1/browser/profiles/work", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        deleted,
        json!({"deleted": true, "id": "work", "reassigned_bots": ["notes"]})
    );
    assert!(!mine.exists(), "profile directory removed");
    assert!(default_dir.exists(), "other profiles untouched");
    assert!(
        members.exists(),
        "another user's same-named profile untouched"
    );
    assert!(
        !rig.manager.info(&rig.admin_id, "work").await.active,
        "session closed"
    );
    let (_, detail) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["browser_profile"], "default");
    let (_, list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/profiles", None),
    )
    .await;
    assert_eq!(profile_ids(&list), vec!["default"]);
    assert_eq!(list["profiles"][0]["bots"], json!(["main", "notes"]));
    // The member's profile is still there.
    let (_, member_list) = call(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/profiles", None),
    )
    .await;
    assert_eq!(profile_ids(&member_list), vec!["default", "work"]);

    // `default` can never be deleted and its data stays.
    let (status, _) = call(
        &rig.app,
        admin_req(&rig.app, "DELETE", "/v1/browser/profiles/default", None),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(default_dir.exists());
    let (status, _) = call(
        &rig.app,
        admin_req(&rig.app, "DELETE", "/v1/browser/profiles/work", None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bot_settings_are_validated_stored_and_returned() {
    let rig = rig(true);
    let (status, put) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({
                "display_name": "  Scout  ",
                "description": "Finds things.",
                "model": {"provider": "default", "model": "test-alternative"},
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{put}");
    assert_eq!(put["bot"]["display_name"], "Scout");
    assert_eq!(put["bot"]["description"], "Finds things.");
    assert_eq!(put["bot"]["model"], "test-alternative");
    assert_eq!(put["bot"]["browser_profile"], "default");
    let (_, detail) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["display_name"], "Scout");
    assert_eq!(detail["description"], "Finds things.");
    assert_eq!(detail["model"], "test-alternative");
    assert_eq!(detail["provider"], "default");
    assert_eq!(detail["browser_profile"], "default");
    let (_, bots) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots", None)).await;
    let notes = bots["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "notes")
        .unwrap()
        .clone();
    assert_eq!(notes["display_name"], "Scout");
    assert_eq!(notes["browser_profile"], "default");

    // Validation failures change nothing.
    for body in [
        json!({"display_name": ""}),
        json!({"display_name": "x".repeat(49)}),
        json!({"description": "d".repeat(281)}),
        json!({"model": {"provider": "nope", "model": "test"}}),
        json!({"model": {"provider": "default", "model": "no-such-model"}}),
        json!({"model": {"provider": "default"}}),
        json!({"browser_profile": "missing"}),
        json!({"browser_profile": "../x"}),
    ] {
        let (status, _) = call(
            &rig.app,
            admin_req(&rig.app, "PUT", "/v1/bots/notes", Some(body.clone())),
        )
        .await;
        assert!(
            status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST,
            "{body}: {status}"
        );
    }
    let (status, _) = call(
        &rig.app,
        admin_req(&rig.app, "PUT", "/v1/bots/notes", Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, detail) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["display_name"], "Scout");

    // null resets model/profile; an empty description clears it.
    let (status, put) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"model": null, "browser_profile": null, "description": ""})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{put}");
    assert!(put["bot"]["model"].is_null());
    assert!(put["bot"]["description"].is_null());
    let (_, detail) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["description"], "");
    assert_eq!(detail["model"], "test");

    // A profile of another user cannot be assigned.
    call(
        &rig.app,
        member_req(
            &rig,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Mine"})),
        ),
    )
    .await;
    let (status, _) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"browser_profile": "mine"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn bot_settings_do_not_leak_between_users() {
    let rig = rig(true);
    call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"display_name": "Admin Notes"})),
        ),
    )
    .await;
    // The member's own `notes` bot (seeded from the same templates) is a
    // separate row with separate settings.
    let (_, before) = call(&rig.app, member_req(&rig, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(before["display_name"], "notes");
    let (status, _) = call(
        &rig.app,
        member_req(
            &rig,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"display_name": "Member Notes", "browser_profile": "missing"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = call(
        &rig.app,
        member_req(
            &rig,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"display_name": "Member Notes"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = call(&rig.app, member_req(&rig, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["display_name"], "Member Notes");
    // A bot the member does not have cannot be edited through their token.
    let (status, _) = call(
        &rig.app,
        member_req(
            &rig,
            "PUT",
            "/v1/bots/ghost",
            Some(json!({"display_name": "x"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, admin_detail) =
        call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(admin_detail["display_name"], "Admin Notes");
}

/// Regression: the desktop parses the takeover/handback/input reply as a
/// session (`id` + `profile_name` required). A reply without them made
/// "Take control" fail with an API error although the server had switched.
#[tokio::test]
async fn session_control_replies_carry_id_and_profile_name() {
    let rig = rig(true);
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "default", true, None)
            .await
            .unwrap(),
    );
    for (uri, body) in [
        ("/v1/browser/sessions/default/takeover", None),
        (
            "/v1/browser/sessions/default/input",
            Some(json!({"type": "key", "key": "Tab"})),
        ),
        ("/v1/browser/sessions/default/handback", None),
        ("/v1/browser/takeover", None),
    ] {
        let (status, info) = call(&rig.app, admin_req(&rig.app, "POST", uri, body)).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(info["id"], "default", "{uri}");
        assert_eq!(info["profile_name"], "Default", "{uri}");
        assert!(info["updated_at"].is_string() && info["controller"].is_string());
    }
}

#[tokio::test]
async fn tabs_and_pointer_flow_through_the_session_api() {
    let rig = rig(true);
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "default", true, None)
            .await
            .unwrap(),
    );
    let base = "/v1/browser/sessions/default";
    // Tab operations need the user in control, like input.
    let open = json!({"url": "https://93.184.216.34/two"});
    let (status, _) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            &format!("{base}/tabs"),
            Some(open.clone()),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    call(
        &rig.app,
        admin_req(&rig.app, "POST", &format!("{base}/takeover"), None),
    )
    .await;

    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", &format!("{base}/tabs"), Some(open)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    let tabs = info["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[1]["id"], "t2");
    assert_eq!(tabs[1]["active"], true);
    assert_eq!(tabs[1]["url"], "https://93.184.216.34/two");
    assert_eq!(tabs[0]["active"], false);

    // Non-public URLs never open a tab.
    for url in [
        "http://10.0.0.1/",
        "http://localhost:9222/",
        "file:///etc/passwd",
    ] {
        let (status, _) = call(
            &rig.app,
            admin_req(
                &rig.app,
                "POST",
                &format!("{base}/tabs"),
                Some(json!({"url": url})),
            ),
        )
        .await;
        assert!(
            status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST,
            "{url}: {status}"
        );
    }
    assert_eq!(
        rig.manager.info(&rig.admin_id, "default").await.tabs.len(),
        2
    );

    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", &format!("{base}/tabs/t1/switch"), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["tabs"][0]["active"], true);
    for bad in ["x1", "t", "t1234567"] {
        let (status, _) = call(
            &rig.app,
            admin_req(&rig.app, "POST", &format!("{base}/tabs/{bad}/close"), None),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }
    let (status, _) = call(
        &rig.app,
        admin_req(&rig.app, "POST", &format!("{base}/tabs/t9/close"), None),
    )
    .await;
    assert!(
        status.is_client_error() && status != StatusCode::NOT_FOUND,
        "{status}"
    );
    let (status, info) = call(
        &rig.app,
        admin_req(&rig.app, "POST", &format!("{base}/tabs/t2/close"), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["tabs"].as_array().unwrap().len(), 1);
    // The last tab cannot be closed.
    let (status, _) = call(
        &rig.app,
        admin_req(&rig.app, "POST", &format!("{base}/tabs/t1/close"), None),
    )
    .await;
    assert!(
        status.is_client_error() && status != StatusCode::NOT_FOUND,
        "{status}"
    );

    // The last click is reported for the live-view cursor, with a growing seq.
    let click = |x: u32, y: u32| {
        admin_req(
            &rig.app,
            "POST",
            &format!("{base}/input"),
            Some(json!({"type": "click", "x": x, "y": y})),
        )
    };
    let (_, info) = call(&rig.app, click(30, 40)).await;
    assert_eq!(info["pointer"]["x"], 30.0);
    assert_eq!(info["pointer"]["action"], "click");
    assert_eq!(info["pointer"]["seq"], 1);
    assert_eq!(info["pointer"]["vw"], 1280);
    let (_, info) = call(&rig.app, click(31, 41)).await;
    assert_eq!(info["pointer"]["seq"], 2);

    // Another user has no session here and sees none of it.
    let (status, _) = call(
        &rig.app,
        member_req(&rig, "POST", &format!("{base}/tabs/t1/switch"), None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, member) = call(&rig.app, member_req(&rig, "GET", "/v1/browser", None)).await;
    assert!(member.get("tabs").is_none() && member.get("pointer").is_none());
}

#[tokio::test]
async fn bot_thinking_level_is_validated_stored_and_returned() {
    let rig = rig(true);
    let (status, put) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"thinking": "high"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{put}");
    assert_eq!(put["bot"]["thinking"], "high");
    let (_, detail) = call(&rig.app, admin_req(&rig.app, "GET", "/v1/bots/notes", None)).await;
    assert_eq!(detail["thinking"], "high");
    // The test model has no thinking control, so no levels are offered.
    assert_eq!(detail["thinking_levels"], json!([]));
    let (status, body) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"thinking": "extreme"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "thinking_unavailable");
    let (status, put) = call(
        &rig.app,
        admin_req(
            &rig.app,
            "PUT",
            "/v1/bots/notes",
            Some(json!({"thinking": null})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{put}");
    assert!(put["bot"]["thinking"].is_null());
}

// ---- 0.74.38: interactive live view ----

/// Both users with a live default session, the admin also with a "work"
/// profile the member must never reach.
async fn live_rig(policy: Policy) -> Rig {
    let rig = rig_with(true, policy);
    call(
        &rig.app,
        admin_req(
            &rig.app,
            "POST",
            "/v1/browser/profiles",
            Some(json!({"name": "Work"})),
        ),
    )
    .await;
    for (user, profile) in [
        (&rig.admin_id, "work"),
        (&rig.admin_id, "default"),
        (&rig.member_id, "default"),
    ] {
        drop(
            rig.manager
                .bot_lease(user, profile, true, None)
                .await
                .unwrap(),
        );
    }
    // The member's list creates their own default profile row.
    call(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/profiles", None),
    )
    .await;
    rig
}

async fn take_over(rig: &Rig, profile: &str) {
    rig.manager
        .set_controller(&rig.admin_id, profile, Controller::User)
        .await
        .unwrap();
}

async fn admin_post(rig: &Rig, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let uri = format!("/v1/browser/sessions/{path}");
    call(&rig.app, admin_req(&rig.app, "POST", &uri, body)).await
}

fn upload_request(token: &str, profile: &str, name: &str, bytes: &[u8]) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(format!("/v1/browser/sessions/{profile}/file-chooser"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("x-filename", name)
        .body(Body::from(bytes.to_vec()))
        .unwrap()
}

const ADMIN_TOKEN: &str = "test-token-that-is-long-enough-123";

fn live_routes() -> Vec<(&'static str, Option<Value>)> {
    vec![
        (
            "input/batch",
            Some(json!({"events": [{"type": "key", "key": "Tab"}]})),
        ),
        ("viewport", Some(json!({"width": 800, "height": 600}))),
        (
            "frames/config",
            Some(json!({"q": 50, "max_w": 800, "every": 2})),
        ),
        ("dialog", Some(json!({"id": "d1", "accept": true}))),
        ("file-chooser", None),
        ("file-chooser/cancel", None),
        ("downloads/f1/save", None),
        ("copy", None),
    ]
}

fn audit_events(rig: &Rig, user: &str) -> Vec<String> {
    rig.store
        .list_audit_for_user(user, 100)
        .unwrap()
        .into_iter()
        .map(|entry| entry.event)
        .collect()
}

#[tokio::test]
async fn live_routes_need_auth_the_owner_of_the_profile_and_control() {
    let rig = live_rig(Policy::empty()).await;
    let before = rig.launcher.calls_for(&rig.admin_id).len();
    for (route, body) in live_routes() {
        let uri = format!("/v1/browser/sessions/work/{route}");
        let (status, _, _) = send(
            &rig.app,
            request(&rig.app, "POST", &uri, false, body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}");
        // A second user cannot see the profile at all.
        let request = if route == "file-chooser" {
            upload_request(&rig.member_token, "work", "a.txt", b"x")
        } else {
            member_req(&rig, "POST", &uri, body.clone())
        };
        let (status, _) = call(&rig.app, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}");
    }
    let (status, _, _) = send(
        &rig.app,
        member_req(&rig, "GET", "/v1/browser/sessions/work/frames", None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(rig.launcher.calls_for(&rig.admin_id).len(), before);

    // While the bot drives, the owner's actions are refused.
    for (route, body) in live_routes() {
        if route == "viewport" || route == "frames/config" {
            continue;
        }
        let status = if route == "file-chooser" {
            let request = upload_request(ADMIN_TOKEN, "work", "a.txt", b"x");
            call(&rig.app, request).await.0
        } else {
            admin_post(&rig, &format!("work/{route}"), body).await.0
        };
        assert_eq!(status, StatusCode::CONFLICT, "{route}");
    }
    // The member's control of their own session is theirs alone.
    rig.manager
        .set_controller(&rig.member_id, "default", Controller::User)
        .await
        .unwrap();
    let (status, _) = admin_post(&rig, "default/copy", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    for (route, body) in [
        (
            "input/batch",
            Some(json!({"events": [{"type": "text", "text": "mine"}]})),
        ),
        ("viewport", Some(json!({"width": 640, "height": 480}))),
        ("copy", None),
    ] {
        let uri = format!("/v1/browser/sessions/default/{route}");
        let (status, _) = call(&rig.app, member_req(&rig, "POST", &uri, body)).await;
        assert_eq!(status, StatusCode::OK, "{route}");
    }
    let admin_calls = rig.launcher.calls_for(&rig.admin_id);
    assert_eq!(admin_calls.len(), before, "{admin_calls:?}");
    assert!(!audit_events(&rig, &rig.admin_id).contains(&"browser.copy".to_owned()));
    assert!(audit_events(&rig, &rig.member_id).contains(&"browser.copy".to_owned()));
}

#[tokio::test]
async fn pointer_input_and_batches_are_checked_then_applied() {
    let rig = live_rig(Policy::empty()).await;
    take_over(&rig, "work").await;
    let events = json!({"events": [
        {"type": "click", "x": 5, "y": 6},
        {"type": "click", "x": 7, "y": 8, "button": "right", "count": 2, "modifiers": ["ctrl", "shift"]},
        {"type": "mouse", "action": "move", "x": 1, "y": 2},
        {"type": "mouse", "action": "down", "x": 1, "y": 2},
        {"type": "mouse", "action": "up", "x": 3, "y": 4, "button": "left"},
        {"type": "wheel", "dx": 0, "dy": 40},
        {"type": "key", "key": "F5"},
        {"type": "key", "key": "k", "modifiers": ["ctrl"]},
        {"type": "text", "text": "hi"},
        {"type": "scroll", "dy": 10}
    ]});
    let (status, reply) = admin_post(&rig, "work/input/batch", Some(events)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["applied"], 10);
    assert_eq!(reply["cursor"], "default");
    assert!(reply["seq"].as_u64().unwrap() > 0);
    let calls = rig.launcher.calls_for(&rig.admin_id);
    for expected in [
        "click_at 5 6",
        "mouse Click 7 8 Right 2 10",
        "mouse Move 1 2 None 0 0",
        "mouse Down 1 2 Left 1 0",
        "mouse Up 3 4 Left 1 0",
        "wheel 3 4 0 40 0",
        "press F5",
        "chord k 2",
        "insert hi",
        "scroll 10",
    ] {
        assert!(
            calls.contains(&expected.to_string()),
            "{expected}: {calls:?}"
        );
    }

    // One bad event refuses the whole batch before anything is sent.
    let before = calls.len();
    for bad in [
        json!({"type": "navigate", "url": "https://93.184.216.34/"}),
        json!({"type": "back"}),
        json!({"type": "click", "x": 4001, "y": 0}),
        json!({"type": "click", "x": 1, "y": 1, "count": 4}),
        json!({"type": "wheel", "dx": 5001, "dy": 0}),
        json!({"type": "wheel", "x": 1, "dx": 0, "dy": 0}),
        json!({"type": "key", "key": "F13"}),
        json!({"type": "text", "text": "x".repeat(2001)}),
    ] {
        let body = json!({"events": [{"type": "key", "key": "Tab"}, bad]});
        let (status, reply) = admin_post(&rig, "work/input/batch", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
        assert_eq!(reply["applied"], 0);
    }
    for body in [
        json!({"events": []}),
        json!({"events": vec![json!({"type": "key", "key": "Tab"}); 33]}),
    ] {
        let (status, _) = admin_post(&rig, "work/input/batch", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    for body in [
        json!({"type": "mouse", "action": "click", "x": 1, "y": 1}),
        json!({"type": "click", "x": 1, "y": 1, "modifiers": ["hyper"]}),
    ] {
        let (status, _) = admin_post(&rig, "work/input", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(rig.launcher.calls_for(&rig.admin_id).len(), before);

    // A failure part way reports how far the batch got.
    rig.launcher.fail_next(&rig.admin_id, "page gone");
    let body = json!({"events": [
        {"type": "text", "text": "a"},
        {"type": "mouse", "action": "move", "x": 1, "y": 1},
        {"type": "text", "text": "never"}
    ]});
    let (status, reply) = admin_post(&rig, "work/input/batch", Some(body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert_eq!(reply["applied"], 1);
    assert!(
        !rig.launcher
            .calls_for(&rig.admin_id)
            .contains(&"insert never".to_owned())
    );
}

/// 0.74.39: every live input is audited by kind only — typed text (which can
/// be a password) never reaches the audit log.
#[tokio::test]
async fn live_input_is_audited_by_kind_and_never_by_content() {
    let rig = live_rig(Policy::empty()).await;
    take_over(&rig, "work").await;
    let (status, _) = admin_post(
        &rig,
        "work/input",
        Some(json!({"type": "text", "text": "s3cret-password"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = admin_post(
        &rig,
        "work/input/batch",
        Some(json!({"events": [
            {"type": "key", "key": "Tab"},
            {"type": "text", "text": "another-secret"}
        ]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let entries = rig.store.list_audit_for_user(&rig.admin_id, 100).unwrap();
    let single = entries
        .iter()
        .find(|e| e.event == "browser.live_input")
        .and_then(|e| e.details.clone())
        .expect("browser.live_input");
    let batch = entries
        .iter()
        .find(|e| e.event == "browser.live_input_batch")
        .and_then(|e| e.details.clone())
        .expect("browser.live_input_batch");
    assert_eq!(single["kind"], "text");
    assert_eq!(batch["kinds"], json!(["key", "text"]));
    for detail in [&single, &batch] {
        let raw = serde_json::to_string(detail).unwrap();
        assert!(!raw.contains("s3cret-password"), "{raw}");
        assert!(!raw.contains("another-secret"), "{raw}");
    }
}

#[tokio::test]
async fn viewport_frames_and_session_fields_follow_the_live_page() {
    let rig = live_rig(Policy::empty()).await;
    // Either side may resize, within bounds.
    let wide = json!({"width": 1600, "height": 900, "dpr": 2});
    let (status, applied) = admin_post(&rig, "work/viewport", Some(wide)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(applied["width"], 1600);
    for body in [
        json!({"width": 319, "height": 600}),
        json!({"width": 800, "height": 1201}),
        json!({"width": 800, "height": 600, "dpr": 2.5}),
    ] {
        let (status, _) = admin_post(&rig, "work/viewport", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    for body in [
        json!({"q": 19, "max_w": 800, "every": 1}),
        json!({"q": 50, "max_w": 2561, "every": 1}),
        json!({"q": 50, "max_w": 800, "every": 7}),
    ] {
        let (status, _) = admin_post(&rig, "work/frames/config", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let config = json!({"q": 50, "max_w": 800, "every": 2});
    let (status, _) = admin_post(&rig, "work/frames/config", Some(config)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &rig.app,
        admin_req(
            &rig.app,
            "GET",
            "/v1/browser/sessions/work/frames?q=95",
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The stream starts with the state, then carries frames and changes.
    let response = rig
        .app
        .clone()
        .oneshot(admin_req(
            &rig.app,
            "GET",
            "/v1/browser/sessions/work/frames?q=60",
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
    let mut body = response.into_body();
    let first = next_event(&mut body).await;
    assert!(first.contains("event: state"), "{first}");
    assert!(first.contains("\"width\":1600"), "{first}");
    // The member's frames never reach this stream.
    rig.launcher.push_frame(&rig.member_id, b"member");
    rig.launcher.push_frame(&rig.admin_id, b"admin");
    let frame = next_event(&mut body).await;
    assert!(frame.contains("event: frame"), "{frame}");
    assert!(frame.contains("id: 1"), "{frame}");
    assert!(frame.contains("\"jpeg\":\"YWRtaW4=\""), "{frame}");
    rig.launcher.set_dialog(
        &rig.admin_id,
        DialogInfo {
            id: "d1".into(),
            host: String::new(),
            kind: "confirm".into(),
            message: "Sure?".into(),
            default_prompt: None,
        },
    );
    let changed = next_event(&mut body).await;
    assert!(changed.contains("event: state"), "{changed}");
    assert!(changed.contains("Sure?"), "{changed}");
    assert!(
        rig.launcher
            .calls_for(&rig.admin_id)
            .contains(&"frames_config 60 1280 1".to_owned())
    );

    // The session entry carries the same live fields, per user.
    let (_, list) = call(
        &rig.app,
        admin_req(&rig.app, "GET", "/v1/browser/sessions", None),
    )
    .await;
    let work = &list["sessions"][1];
    assert_eq!(work["loading"], false);
    assert_eq!(work["viewport"]["width"], 1600);
    assert_eq!(work["cursor"], "default");
    assert_eq!(work["dialog"]["id"], "d1");
    let (_, mine) = call(&rig.app, member_req(&rig, "GET", "/v1/browser", None)).await;
    assert_eq!(mine["viewport"]["width"], 1280);
    assert!(mine.get("dialog").is_none());
}

async fn next_event(body: &mut Body) -> String {
    let frame = tokio::time::timeout(Duration::from_secs(5), http_body_util::BodyExt::frame(body))
        .await
        .expect("an event in time")
        .expect("an open stream")
        .unwrap();
    String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
}

#[tokio::test]
async fn dialogs_uploads_downloads_and_copy_act_for_the_owner_only() {
    let rig = live_rig(Policy::from_text("synthetic blocked phrase")).await;
    take_over(&rig, "work").await;
    rig.launcher.set_dialog(
        &rig.admin_id,
        DialogInfo {
            id: "d1".into(),
            host: String::new(),
            kind: "prompt".into(),
            message: "Name?".into(),
            default_prompt: None,
        },
    );
    let long = json!({"id": "d1", "accept": true, "prompt_text": "x".repeat(2001)});
    let (status, _) = admin_post(&rig, "work/dialog", Some(long)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let answer = json!({"id": "d1", "accept": true, "prompt_text": "Ada"});
    let (status, session) = admin_post(&rig, "work/dialog", Some(answer.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session["id"], "work");
    assert!(session.get("dialog").is_none());
    let (status, _) = admin_post(&rig, "work/dialog", Some(answer)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Upload: no chooser, bad names, then one file that does not stay on disk.
    let (status, _) = call(
        &rig.app,
        upload_request(ADMIN_TOKEN, "work", "a.txt", b"body"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    rig.launcher.set_file_chooser(
        &rig.admin_id,
        ChooserInfo {
            mode: "selectSingle".into(),
        },
    );
    let long_name = "x".repeat(201);
    for (name, bytes, expected) in [
        (
            long_name.as_str(),
            &b"x"[..],
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        ("a.txt", &b""[..], StatusCode::UNPROCESSABLE_ENTITY),
        (
            "synthetic blocked phrase.txt",
            &b"x"[..],
            StatusCode::FORBIDDEN,
        ),
    ] {
        let (status, _) = call(&rig.app, upload_request(ADMIN_TOKEN, "work", name, bytes)).await;
        assert_eq!(status, expected, "{name}");
    }
    let too_big = vec![0u8; 25 * 1024 * 1024 + 1];
    let (status, _) = call(
        &rig.app,
        upload_request(ADMIN_TOKEN, "work", "big.bin", &too_big),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // Larger than the JSON body limit is fine here.
    let file = vec![7u8; 3 * 1024 * 1024];
    let (status, body) = call(
        &rig.app,
        upload_request(ADMIN_TOKEN, "work", "photo.jpg", &file),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        rig.launcher
            .calls_for(&rig.admin_id)
            .contains(&format!("chooser_file {} bytes", file.len()))
    );
    // The copy stays while the session does: the page reads it later.
    let kept = rig.launcher.uploaded_paths(&rig.admin_id);
    let temp = rig.manager.temp_dir(&rig.admin_id).unwrap();
    assert!(kept.last().unwrap().starts_with(temp));
    assert_eq!(std::fs::read(kept.last().unwrap()).unwrap(), file);
    rig.launcher.set_file_chooser(
        &rig.admin_id,
        ChooserInfo {
            mode: "selectSingle".into(),
        },
    );
    let (status, _) = admin_post(&rig, "work/file-chooser/cancel", None).await;
    assert_eq!(status, StatusCode::OK);

    // Downloads: a non-public address is refused before any fetch.
    let offer = |id: &str| DownloadOffer {
        id: id.into(),
        filename: "report.pdf".into(),
        host: "files.example".into(),
        mime: "application/pdf".into(),
    };
    rig.launcher
        .set_download_offer(&rig.admin_id, offer("f1"), "http://127.0.0.1/x.pdf");
    let (status, _) = admin_post(&rig, "work/downloads/f1/save", None).await;
    assert!(status.is_client_error(), "{status}");
    assert!(
        !rig.launcher
            .calls_for(&rig.admin_id)
            .iter()
            .any(|call| call.starts_with("download_url"))
    );
    rig.launcher
        .set_download_offer(&rig.admin_id, offer("f2"), "https://93.184.216.34/r.pdf");
    let (status, _) = admin_post(&rig, "work/downloads/nope/save", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, saved) = admin_post(&rig, "work/downloads/f2/save", None).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["filename"], "report.pdf");
    assert_eq!(saved["mime"], "application/pdf");
    assert!(saved["bytes"].as_u64().unwrap() > 0);
    let hash = saved["artifact_hash"].as_str().unwrap();
    assert!(rig.store.user_owns_artifact(&rig.admin_id, hash).unwrap());
    assert!(!rig.store.user_owns_artifact(&rig.member_id, hash).unwrap());

    // Copy, and the blocklist on what is copied.
    let (status, copied) = admin_post(&rig, "work/copy", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(copied["text"], "selected text");
    rig.launcher.update_live(&rig.admin_id, |live| {
        live.selection = "a synthetic blocked phrase".into();
    });
    let (status, body) = admin_post(&rig, "work/copy", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let events = audit_events(&rig, &rig.admin_id);
    for event in [
        "browser.user_upload",
        "browser.user_download",
        "browser.copy",
    ] {
        assert_eq!(
            events.iter().filter(|e| *e == event).count(),
            1,
            "{event}: {events:?}"
        );
        assert!(!audit_events(&rig, &rig.member_id).contains(&event.to_owned()));
    }
}

#[tokio::test]
async fn social_platforms_report_what_was_last_seen_per_user() {
    let rig = rig(true);
    for platform in ["google", "youtube"] {
        let (status, body) = call(
            &rig.app,
            admin_req(
                &rig.app,
                "POST",
                "/v1/browser/social/open",
                Some(json!({"platform": platform})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["code"], "use_google_connector");
    }
    assert!(rig.launcher.launches().is_empty());
    let status_of = |body: &Value, id: &str| {
        body["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };
    drop(
        rig.manager
            .bot_lease(&rig.admin_id, "social", true, None)
            .await
            .unwrap(),
    );
    rig.manager.note_signin_url(
        &rig.admin_id,
        "social",
        "https://www.linkedin.com/checkpoint/challenge/1",
    );
    let uri = "/v1/browser/social/status";
    let (_, body) = call(&rig.app, admin_req(&rig.app, "GET", uri, None)).await;
    let ids: Vec<_> = body["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["linkedin", "instagram", "x", "facebook"]);
    let linkedin = status_of(&body, "linkedin");
    assert_eq!(linkedin["state"], "needs_you");
    assert!(linkedin["message"].is_string() && linkedin["checked_at"].is_string());
    assert_eq!(status_of(&body, "x")["state"], "unknown");
    // A later account check wins over the remembered checkpoint.
    tokio::time::sleep(Duration::from_millis(20)).await;
    rig.launcher.set_cookies(
        &rig.admin_id,
        vec![(".linkedin.com".into(), "li_at".into())],
    );
    rig.manager
        .account_status(&rig.admin_id, "social")
        .await
        .unwrap();
    let (_, body) = call(&rig.app, admin_req(&rig.app, "GET", uri, None)).await;
    assert_eq!(status_of(&body, "linkedin")["state"], "signed_in");
    assert_eq!(status_of(&body, "x")["state"], "needs_you");
    let (_, other) = call(&rig.app, member_req(&rig, "GET", uri, None)).await;
    for platform in ["linkedin", "x"] {
        assert_eq!(status_of(&other, platform)["state"], "unknown");
    }
}
