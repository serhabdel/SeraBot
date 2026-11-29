//! The live view against a scripted DevTools server (no Chromium).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};

use super::ChromiumBackend;
use super::live::{FramePayload, allowed_cursor, clamp_viewport};
use crate::browser::manager::{
    BrowserBackend, Controller, LiveState, Modifiers, MouseAction, MouseButton, Viewport,
};
use crate::browser::outline::RefTarget;
use crate::browser::testing::{CdpLog, scripted_cdp};

/// Replies to every command; `Test.emit` makes the server send its events.
/// `mouse` events follow a mouse press.
async fn backend(on_press: Vec<Value>) -> (ChromiumBackend, CdpLog) {
    let selection: Arc<Mutex<String>> = Arc::new(Mutex::new(r#"{"text":"hello world"}"#.into()));
    let (cdp, log) = scripted_cdp(move |method, params| {
        let mut events = Vec::new();
        let result = match method {
            "Test.emit" => {
                events = params["events"].as_array().cloned().unwrap_or_default();
                json!({})
            }
            "Test.selection" => {
                *selection.lock().unwrap() = params["value"].as_str().unwrap().to_owned();
                json!({})
            }
            "Input.dispatchMouseEvent" => {
                if params["type"] == "mousePressed" {
                    events = on_press.clone();
                }
                json!({})
            }
            "Runtime.evaluate" => {
                let script = params["expression"].as_str().unwrap_or_default();
                let value = if script.contains("elementFromPoint") {
                    "url(x.png), pointer".to_owned()
                } else {
                    selection.lock().unwrap().clone()
                };
                json!({"result": {"value": value}})
            }
            "Page.getLayoutMetrics" => json!({"cssVisualViewport": {"pageX": 0, "pageY": 40}}),
            "Page.captureScreenshot" => json!({"data": "/9j/"}),
            _ => json!({}),
        };
        (result, events)
    })
    .await;
    let root = std::env::temp_dir().join("serabot-live-view-tests");
    (ChromiumBackend::for_test(cdp, root), log)
}

fn event(method: &str, params: Value) -> Value {
    json!({"method": method, "params": params, "sessionId": "S1"})
}

async fn emit(backend: &ChromiumBackend, events: Vec<Value>) {
    backend
        .cdp
        .call(None, "Test.emit", json!({"events": events}))
        .await
        .unwrap();
}

fn calls(log: &CdpLog, method: &str) -> Vec<Value> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == method)
        .map(|(_, p)| p.clone())
        .collect()
}

async fn wait_for(log: &CdpLog, method: &str, count: usize) -> Vec<Value> {
    for _ in 0..200 {
        let found = calls(log, method);
        if found.len() >= count {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{method} was not called {count} times");
}

async fn state_where(
    events: &mut tokio::sync::broadcast::Receiver<LiveState>,
    wanted: impl Fn(&LiveState) -> bool,
) -> LiveState {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let state = events.recv().await.unwrap();
            if wanted(&state) {
                return state;
            }
        }
    })
    .await
    .expect("state")
}

#[test]
fn viewports_and_cursors_are_clamped() {
    let wanted = |width, height, dpr| Viewport { width, height, dpr };
    let phone = clamp_viewport(wanted(100, 100, 0.5), Controller::User);
    assert_eq!(phone, wanted(320, 240, 1.0));
    assert_eq!(
        clamp_viewport(wanted(390, 800, 2.0), Controller::Bot).width,
        800
    );
    let large = clamp_viewport(wanted(4000, 4000, 3.0), Controller::User);
    assert_eq!((large.width, large.height), (1920, 1200));
    assert!(f64::from(large.width) * large.dpr <= 2560.0 + 1e-6);
    assert!(f64::from(large.height) * large.dpr <= 1600.0 + 1e-6);
    assert_eq!(
        clamp_viewport(wanted(800, 600, f64::NAN), Controller::User).dpr,
        1.0
    );
    assert_eq!(allowed_cursor("url(a.png) 2 2, grab"), "grab");
    assert_eq!(allowed_cursor("nwse-resize"), "nwse-resize");
    assert_eq!(allowed_cursor("evil-resize"), "default");
}

#[tokio::test]
async fn a_drag_keeps_the_button_mask_and_modifiers() {
    let (backend, log) = backend(Vec::new()).await;
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    for (action, button) in [
        (MouseAction::Move, MouseButton::Left),
        (MouseAction::Down, MouseButton::Left),
        (MouseAction::Move, MouseButton::None),
        (MouseAction::Up, MouseButton::Left),
    ] {
        backend
            .mouse(action, 5.0, 6.0, button, 2, shift)
            .await
            .unwrap();
    }
    backend.wheel(1.0, 2.0, 3.0, 4.0, shift).await.unwrap();
    let sent = calls(&log, "Input.dispatchMouseEvent");
    let seen: Vec<(String, String, u64)> = sent
        .iter()
        .map(|p| {
            (
                p["type"].as_str().unwrap().into(),
                p["button"].as_str().unwrap_or("-").into(),
                p["buttons"].as_u64().unwrap(),
            )
        })
        .collect();
    let expect = |a: &str, b: &str, c| (a.to_owned(), b.to_owned(), c);
    assert_eq!(
        seen,
        [
            expect("mouseMoved", "none", 0),
            expect("mousePressed", "left", 1),
            expect("mouseMoved", "left", 1),
            expect("mouseReleased", "left", 0),
            expect("mouseWheel", "-", 0),
        ]
    );
    assert_eq!(sent[1]["clickCount"], 2);
    assert_eq!(sent[1]["modifiers"], 8);
    assert_eq!(sent[4]["deltaX"], 3.0);
    assert!(
        backend
            .mouse(
                MouseAction::Move,
                f64::NAN,
                0.0,
                MouseButton::None,
                0,
                shift
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn chords_send_editor_commands_without_text() {
    let (backend, log) = backend(Vec::new()).await;
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    backend.press_chord("a", ctrl).await.unwrap();
    backend.press("a").await.unwrap();
    let sent = calls(&log, "Input.dispatchKeyEvent");
    assert_eq!(sent[0]["type"], "rawKeyDown");
    assert_eq!(sent[0]["commands"], json!(["selectAll"]));
    assert_eq!(sent[0]["modifiers"], 2);
    assert!(sent[0].get("text").is_none());
    assert_eq!(sent[2]["text"], "a");
    assert!(sent[2].get("commands").is_none());
}

#[tokio::test]
async fn selection_is_cut_to_length_and_passwords_are_refused() {
    let (backend, _) = backend(Vec::new()).await;
    assert_eq!(backend.selection_text(5).await.unwrap(), "hello");
    backend
        .cdp
        .call(
            None,
            "Test.selection",
            json!({"value": r#"{"password":true}"#}),
        )
        .await
        .unwrap();
    assert!(backend.selection_text(5).await.is_err());
    assert_eq!(backend.cursor_at(1.0, 1.0).await.unwrap(), "pointer");
}

#[tokio::test]
async fn screencast_follows_subscribers_and_tabs() {
    let (backend, log) = backend(Vec::new()).await;
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF]);
    let frame = |session: &str| {
        json!({"method": "Page.screencastFrame", "sessionId": session,
               "params": {"data": jpeg, "sessionId": 7}})
    };
    let mut first = backend.frames().await.unwrap();
    let second = backend.frames().await.unwrap();
    assert_eq!(calls(&log, "Page.startScreencast").len(), 1);
    // A frame of a tab that is not ours or not active is dropped, unacked.
    emit(&backend, vec![frame("S9"), frame("S1")]).await;
    let payload: FramePayload = serde_json::from_slice(&first.recv().await.unwrap()).unwrap();
    assert_eq!((payload.seq, payload.tab.as_str()), (1, "t1"));
    assert_eq!(
        (payload.w, payload.h, payload.jpeg),
        (1280, 800, jpeg.clone())
    );
    let acks = wait_for(&log, "Page.screencastFrameAck", 1).await;
    assert_eq!(acks, [json!({"sessionId": 7})]);

    // An oversized frame lowers the quality and is not forwarded.
    let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 600 * 1024]);
    emit(
        &backend,
        vec![event(
            "Page.screencastFrame",
            json!({"data": big, "sessionId": 8}),
        )],
    )
    .await;
    let starts = wait_for(&log, "Page.startScreencast", 2).await;
    assert_eq!(starts[1]["quality"], 50);
    assert!(first.try_recv().is_err());

    {
        let mut set = super::lock_tabs(&backend.tabs);
        let label = set.reserve("T2".into(), "S2".into());
        set.mark_ready(&label);
    }
    backend.switch_tab("t1").await.unwrap();
    backend.switch_tab("t2").await.unwrap();
    wait_for(&log, "Page.startScreencast", 3).await;

    drop((first, second));
    wait_for(&log, "Page.stopScreencast", 3).await;
    assert_eq!(calls(&log, "Page.startScreencast").len(), 3);
}

#[tokio::test]
async fn a_dialog_is_held_does_not_hang_a_click_and_is_answered_once() {
    let opening = event(
        "Page.javascriptDialogOpening",
        json!({"type": "confirm", "message": "Sure?"}),
    );
    let (backend, log) = backend(vec![opening]).await;
    let mut states = backend.state_events().await.unwrap();
    backend.click_at(1.0, 1.0).await.unwrap();
    let dialog = state_where(&mut states, |s| s.dialog.is_some())
        .await
        .dialog
        .unwrap();
    assert_eq!(dialog.kind, "confirm");
    assert!(backend.screenshot_jpeg().await.is_err());
    assert!(calls(&log, "Page.handleJavaScriptDialog").is_empty());
    backend.answer_dialog(&dialog.id, true, None).await.unwrap();
    assert!(backend.answer_dialog(&dialog.id, true, None).await.is_err());
    assert_eq!(
        calls(&log, "Page.handleJavaScriptDialog"),
        [json!({"accept": true})]
    );
    assert!(backend.live_state().await.unwrap().dialog.is_none());
}

#[tokio::test]
async fn beforeunload_is_accepted_and_an_unanswered_dialog_expires() {
    let (backend, log) = backend(Vec::new()).await;
    let open = |kind: &str| {
        event(
            "Page.javascriptDialogOpening",
            json!({"type": kind, "message": "m"}),
        )
    };
    emit(&backend, vec![open("beforeunload")]).await;
    let handled = wait_for(&log, "Page.handleJavaScriptDialog", 1).await;
    assert_eq!(handled[0]["accept"], true);
    let mut states = backend.state_events().await.unwrap();
    emit(&backend, vec![open("alert")]).await;
    state_where(&mut states, |s| s.dialog.is_some()).await;
    // The bot drives: dismissed after 60 s.
    backend.live.age_dialogs(Duration::from_secs(58));
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(calls(&log, "Page.handleJavaScriptDialog").len(), 1);
    backend.live.age_dialogs(Duration::from_secs(2));
    let handled = wait_for(&log, "Page.handleJavaScriptDialog", 2).await;
    assert_eq!(handled[1]["accept"], false);
}

#[tokio::test]
async fn a_dialog_awaiting_approval_is_held_for_a_bounded_time() {
    let (backend, log) = backend(Vec::new()).await;
    let mut states = backend.state_events().await.unwrap();
    let opening = event(
        "Page.javascriptDialogOpening",
        json!({"type": "confirm", "message": "m", "url": "https://shop.example/x"}),
    );
    emit(&backend, vec![opening]).await;
    let dialog = state_where(&mut states, |s| s.dialog.is_some())
        .await
        .dialog
        .unwrap();
    assert_eq!(dialog.host, "shop.example");
    assert!(!backend.holding_dialog());
    backend.hold_dialog(&dialog.id);
    assert!(backend.holding_dialog());
    backend.live.age_dialogs(Duration::from_secs(600));
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(calls(&log, "Page.handleJavaScriptDialog").is_empty());
    // Commands fail at once, naming the dialog.
    let error = backend.screenshot_jpeg().await.unwrap_err().to_string();
    assert!(error.contains(&dialog.id), "{error}");
    backend.live.age_dialogs(Duration::from_secs(3000));
    let handled = wait_for(&log, "Page.handleJavaScriptDialog", 1).await;
    assert_eq!(handled[0]["accept"], false);
}

#[tokio::test]
async fn an_action_that_opens_a_dialog_after_dispatch_succeeds() {
    let opening = event(
        "Page.javascriptDialogOpening",
        json!({"type": "alert", "message": "m"}),
    );
    // The command opens a dialog, so its reply never comes.
    let (cdp, _) = scripted_cdp(move |method, _| match method {
        "DOM.resolveNode" => (json!({"object": {"objectId": "o"}}), Vec::new()),
        "Runtime.callFunctionOn" => (json!({"__silent": true}), vec![opening.clone()]),
        _ => (json!({}), Vec::new()),
    })
    .await;
    let root = std::env::temp_dir().join("serabot-live-view-tests");
    let backend = ChromiumBackend::for_test(cdp, root);
    backend.set_refs(vec![RefTarget {
        backend_node_id: 1,
        role: "textbox".into(),
        name: "n".into(),
    }]);
    backend.select_text_ref("e1", false).await.unwrap();
    // The next one is not sent at all, so it fails.
    assert!(backend.select_text_ref("e1", false).await.is_err());
}

#[tokio::test]
async fn state_chooser_download_and_viewport() {
    let (backend, log) = backend(Vec::new()).await;
    let mut states = backend.state_events().await.unwrap();
    let begin = |url: &str| {
        json!({"method": "Browser.downloadWillBegin",
               "params": {"guid": "g", "url": url, "suggestedFilename": "../a.pdf"}})
    };
    emit(
        &backend,
        vec![
            event("Page.frameStartedLoading", json!({"frameId": "T1"})),
            event(
                "Page.fileChooserOpened",
                json!({"mode": "selectMultiple", "backendNodeId": 9}),
            ),
            begin("http://127.0.0.1/private"),
            begin("https://files.example.com/a.pdf?token=s"),
        ],
    )
    .await;
    let state = state_where(&mut states, |s| s.download.is_some()).await;
    assert!(state.loading);
    assert_eq!(state.file_chooser.unwrap().mode, "selectMultiple");
    let offer = state.download.unwrap();
    assert_eq!(
        (offer.filename.as_str(), offer.host.as_str()),
        ("a.pdf", "files.example.com")
    );
    assert!(!serde_json::to_string(&offer).unwrap().contains("token"));
    assert_eq!(
        backend.download_offer(&offer.id).await.unwrap(),
        "https://files.example.com/a.pdf?token=s"
    );
    backend
        .chooser_set_file(std::path::Path::new("upload.txt"))
        .await
        .unwrap();
    assert_eq!(calls(&log, "DOM.setFileInputFiles")[0]["backendNodeId"], 9);
    assert!(backend.chooser_cancel().await.is_err());

    backend.note_controller(Controller::User);
    let narrow = Viewport {
        width: 400,
        height: 700,
        dpr: 2.0,
    };
    assert_eq!(backend.set_viewport(narrow).await.unwrap(), narrow);
    backend.note_controller(Controller::Bot);
    let applied = wait_for(&log, "Emulation.setDeviceMetricsOverride", 2).await;
    assert_eq!(applied[1]["width"], 800);

    let wide = Viewport {
        width: 1600,
        height: 900,
        dpr: 1.0,
    };
    backend.set_viewport(wide).await.unwrap();
    backend.screenshot_jpeg().await.unwrap();
    let clip = calls(&log, "Page.captureScreenshot")[0]["clip"].clone();
    assert_eq!(
        (clip["scale"].as_f64(), clip["y"].as_f64()),
        (Some(0.8), Some(40.0))
    );
    assert!((backend.last_shot_scale() - 0.8).abs() < 1e-9);
}

/// 0.74.39 hardening: resizing the pane mid-stream restarts the screencast with
/// the new width, so frames keep matching the visible page.
#[tokio::test]
async fn a_resize_mid_stream_restarts_the_cast_with_the_new_width() {
    let (backend, log) = backend(Vec::new()).await;
    let mut frames = backend.frames().await.unwrap();
    assert_eq!(calls(&log, "Page.startScreencast").len(), 1);
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF]);
    emit(
        &backend,
        vec![json!({"method": "Page.screencastFrame", "sessionId": "S1",
                     "params": {"data": jpeg, "sessionId": 1}})],
    )
    .await;
    frames.recv().await.unwrap();

    let wide = Viewport {
        width: 1600,
        height: 900,
        dpr: 1.0,
    };
    backend.set_viewport(wide).await.unwrap();
    let starts = wait_for(&log, "Page.startScreencast", 2).await;
    assert_eq!(starts[1]["maxWidth"], 1600);
    // The old cast was stopped before the new one started.
    let stops = wait_for(&log, "Page.stopScreencast", 1).await;
    assert_eq!(stops.len(), 1);
}

/// 0.74.39 hardening: a client that joins a running stream (a reconnect after
/// an SSE drop) gets the last picture immediately, because a still page sends
/// no new frame.
#[tokio::test]
async fn a_joining_subscriber_gets_the_last_frame() {
    let (backend, _log) = backend(Vec::new()).await;
    let mut first = backend.frames().await.unwrap();
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF]);
    emit(
        &backend,
        vec![json!({"method": "Page.screencastFrame", "sessionId": "S1",
                     "params": {"data": jpeg, "sessionId": 1}})],
    )
    .await;
    let payload: FramePayload = serde_json::from_slice(&first.recv().await.unwrap()).unwrap();
    assert_eq!(payload.seq, 1);

    // A second view (the dock plus the focus view) joins the running stream.
    let mut second = backend.frames().await.unwrap();
    let replayed: FramePayload = serde_json::from_slice(&second.recv().await.unwrap()).unwrap();
    assert_eq!(replayed.seq, 1, "the last frame is replayed to the joiner");
    assert_eq!(replayed.jpeg, jpeg);
}

/// 0.74.39 hardening: a download the bot itself started is not offered as a
/// save-to-PC card.
#[tokio::test]
async fn a_bot_download_is_not_offered_as_a_save_card() {
    let (backend, _log) = backend(Vec::new()).await;
    backend
        .live
        .bot_download
        .store(true, std::sync::atomic::Ordering::SeqCst);
    emit(
        &backend,
        vec![json!({"method": "Browser.downloadWillBegin",
                    "params": {"guid": "g", "url": "https://files.example.com/a.pdf",
                               "suggestedFilename": "a.pdf"}})],
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(backend.live_state().await.unwrap().download.is_none());
}

/// 0.74.39 hardening: a dialog storm (one dialog per tab) keeps one per tab,
/// the active tab's dialog wins, and answering it reveals the other one.
#[tokio::test]
async fn a_dialog_storm_keeps_one_per_tab_and_the_active_tab_wins() {
    let (backend, _log) = backend(Vec::new()).await;
    let mut states = backend.state_events().await.unwrap();
    {
        let mut set = super::lock_tabs(&backend.tabs);
        let label = set.reserve("T2".into(), "S2".into());
        set.mark_ready(&label);
    }
    let on_s1 = event(
        "Page.javascriptDialogOpening",
        json!({"type": "alert", "message": "first tab"}),
    );
    let on_s2 = json!({"method": "Page.javascriptDialogOpening", "sessionId": "S2",
                       "params": {"type": "confirm", "message": "second tab"}});
    emit(&backend, vec![on_s1, on_s2]).await;
    backend.switch_tab("t2").await.unwrap();
    let state = state_where(&mut states, |s| {
        s.dialog.as_ref().is_some_and(|d| d.message == "second tab")
    })
    .await;
    let first = state.dialog.unwrap();
    assert_eq!(first.message, "second tab");
    // Answering it reveals the first tab's dialog.
    backend.answer_dialog(&first.id, true, None).await.unwrap();
    let state = state_where(&mut states, |s| s.dialog.is_some()).await;
    assert_eq!(state.dialog.unwrap().message, "first tab");
    // Answering the active tab's dialog does not touch the other one.
    assert!(!backend.holding_dialog());
}
