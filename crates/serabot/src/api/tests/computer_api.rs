//! Computer control over HTTP (0.75.5): the poll body, the status, the remote
//! stop, and isolation between members.

use super::*;

async fn poll(app: &Router, token: &str, body: Value) -> Response {
    app.clone()
        .oneshot(request_with_token(
            "POST",
            "/v1/local/poll",
            token,
            Some(body),
        ))
        .await
        .unwrap()
}

async fn status(app: &Router, token: &str) -> Value {
    let response = app
        .clone()
        .oneshot(request_with_token("GET", "/v1/local/status", token, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    read_json(response).await
}

async fn stop(app: &Router, token: &str) -> Value {
    let response = app
        .clone()
        .oneshot(request_with_token(
            "POST",
            "/v1/local/computer/stop",
            token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    read_json(response).await
}

#[tokio::test]
async fn computer_sessions_are_reported_by_the_desktop_and_stopped_by_their_owner_only() {
    let (app, _, store) = app_with_root(true, Policy::empty(), temp_base());
    let alice = store
        .create_user("subject-pca", "pca@example.example", "Synthetic A")
        .unwrap();
    let bob = store
        .create_user("subject-pcb", "pcb@example.example", "Synthetic B")
        .unwrap();
    let alice_token = mint_for(&store, &alice.id, "pc-a");
    let bob_token = mint_for(&store, &bob.id, "pc-b");
    let live = json!({"roots": [], "wait_secs": 0,
        "computer": {"bot": "main", "mode": "view", "expires_in_secs": 840, "state": "ready"}});

    // A desktop from before computer control still polls as it always did.
    let old = poll(&app, &alice_token, json!({"roots": [], "wait_secs": 0})).await;
    assert_eq!(old.status(), StatusCode::OK);
    assert!(status(&app, &alice_token).await["computer"].is_null());

    assert_eq!(
        poll(&app, &alice_token, live.clone()).await.status(),
        StatusCode::OK
    );
    let seen = status(&app, &alice_token).await["computer"].clone();
    assert_eq!(seen["bot"], "main");
    assert_eq!(seen["mode"], "view");
    assert_eq!(seen["state"], "ready");
    assert!((830..=840).contains(&seen["expires_in_secs"].as_u64().unwrap()));
    assert_eq!(seen.as_object().unwrap().len(), 4);

    // Bob sees nothing of it and cannot stop it.
    assert!(status(&app, &bob_token).await["computer"].is_null());
    assert_eq!(stop(&app, &bob_token).await, json!({"stopped": false}));
    assert!(status(&app, &alice_token).await["computer"].is_object());

    assert_eq!(stop(&app, &alice_token).await, json!({"stopped": true}));
    assert_eq!(stop(&app, &alice_token).await, json!({"stopped": false}));
    assert!(status(&app, &alice_token).await["computer"].is_null());
    // The desktop hears it on its next poll and can answer.
    let next = read_json(poll(&app, &alice_token, live).await).await;
    assert_eq!(next["request"]["op"], "pc_stop");
    assert_eq!(next["request"]["root"], "computer");
    let path = format!(
        "/v1/local/result/{}",
        next["request"]["id"].as_str().unwrap()
    );
    let answer = json!({"ok": true, "text": "{\"status\":\"stopped\"}"});
    for (token, expected) in [
        (&bob_token, StatusCode::NOT_FOUND),
        (&alice_token, StatusCode::OK),
    ] {
        let response = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &path,
                token,
                Some(answer.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }

    let audited = |user: &str| {
        store
            .list_audit_for_user(user, 50)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.event.starts_with("computer."))
            .map(|entry| entry.event)
            .collect::<Vec<_>>()
    };
    let mut events = audited(&alice.id);
    events.sort();
    assert_eq!(events, ["computer.started", "computer.stopped"]);
    assert!(audited(&bob.id).is_empty());
    let sent = store.events_after(&alice.id, 0, 50).unwrap();
    assert_eq!(
        sent.iter()
            .filter(|event| event.kind == "computer.session")
            .count(),
        2
    );
}

#[tokio::test]
async fn a_malformed_computer_report_is_refused() {
    let (app, _, store) = app_with_root(true, Policy::empty(), temp_base());
    let user = store
        .create_user("subject-pcm", "pcm@example.example", "Synthetic M")
        .unwrap();
    let token = mint_for(&store, &user.id, "pc-m");
    for computer in [
        json!({"bot": "../x", "mode": "view", "expires_in_secs": 60, "state": "ready"}),
        json!({"bot": "main", "mode": "admin", "expires_in_secs": 60, "state": "ready"}),
        json!({"bot": "main", "mode": "view", "expires_in_secs": 60, "state": "ready", "x": 1}),
    ] {
        let response = poll(
            &app,
            &token,
            json!({"roots": [], "wait_secs": 0, "computer": computer}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(status(&app, &token).await["computer"].is_null());
    }
    // `null` and a stopped session both mean there is none.
    for computer in [
        Value::Null,
        json!({"bot": "main", "mode": "view", "expires_in_secs": 60, "state": "stopped"}),
    ] {
        let response = poll(
            &app,
            &token,
            json!({"roots": [], "wait_secs": 0, "computer": computer}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(status(&app, &token).await["computer"].is_null());
    }
}
