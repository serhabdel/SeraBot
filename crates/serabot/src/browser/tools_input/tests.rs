use std::collections::HashSet;
use std::time::Duration;

use super::super::testing::{FakeLauncher, FakeResolver, manager_with};
use super::super::tools::register_browser_tools;
use super::*;
use crate::browser::{BrowserManager, Controller, DialogInfo, DownloadOffer};
use crate::gateway::ToolRegistry;
use crate::maker::ArtifactStore;
use crate::store::Store;

struct Harness {
    registry: ToolRegistry,
    launcher: Arc<FakeLauncher>,
    manager: Arc<BrowserManager>,
}

fn harness(blocked: &str) -> Harness {
    let (manager, launcher) = manager_with(4, Duration::from_secs(600));
    let dir = std::env::temp_dir().join(format!("serabot-input-art-{}", uuid::Uuid::new_v4()));
    let mut registry = ToolRegistry::default();
    register_browser_tools(
        &mut registry,
        BrowserToolDeps {
            manager: manager.clone(),
            resolver: Arc::new(FakeResolver::default()),
            artifacts: Some(Arc::new(ArtifactStore::new(dir).unwrap())),
            store: Store::open_in_memory(384).unwrap(),
            policy: Arc::new(crate::policy::Policy::from_text(blocked)),
            auto_dismiss_banners: false,
        },
    )
    .unwrap();
    Harness {
        registry,
        launcher,
        manager,
    }
}

async fn run(h: &Harness, user: &str, tool: &str, args: Value) -> Result<ToolOutput> {
    let context = ToolContext {
        user_id: user.into(),
        actor: user.into(),
        bot: "main".into(),
        task_id: None,
        turn_id: None,
        conversation_id: None,
        allowed_tools: HashSet::new(),
        require_approval: HashSet::new(),
    };
    h.registry.get(tool).unwrap().execute(args, &context).await
}

async fn open(h: &Harness, user: &str) {
    run(
        h,
        user,
        "browser_navigate",
        json!({"url": "https://93.184.216.34/"}),
    )
    .await
    .unwrap();
}

fn pointer_calls() -> Vec<(&'static str, Value)> {
    vec![
        ("browser_click", json!({"x": 10, "y": 10})),
        ("browser_mouse", json!({"action": "move", "x": 10, "y": 10})),
        (
            "browser_drag",
            json!({"from_x": 1, "from_y": 1, "to_x": 9, "to_y": 9}),
        ),
        ("browser_hover", json!({"x": 10, "y": 10})),
    ]
}

#[test]
fn effect_flags_and_no_new_destructive_tool() {
    let h = harness("");
    for (name, effect) in [
        ("browser_click", true),
        ("browser_press", true),
        ("browser_mouse", true),
        ("browser_drag", true),
        ("browser_download", true),
        ("browser_dialog", true),
        ("browser_scroll", false),
        ("browser_hover", false),
        ("browser_select_text", false),
        ("browser_copy", false),
    ] {
        let tool = h.registry.get(name).unwrap();
        assert_eq!(tool.spec().external_effect, effect, "{name}");
        assert!(!crate::gateway::is_destructive_tool(name), "{name}");
        assert!(crate::tools::known_tool_names().contains(&name), "{name}");
        assert!(crate::collaboration::SHARED_TOOLS.contains(&name), "{name}");
    }
}

#[test]
fn keys_and_chords() {
    for key in ["Enter", "F1", "f12", "Insert", "a", "7", "/", "+", " "] {
        assert!(valid_key(key), "{key}");
    }
    for key in ["F0", "F13", "F01", "Control", "ab", "é", ""] {
        assert!(!valid_key(key), "{key}");
    }
    let (key, mods) = chord_arg(&json!({"key": "Ctrl+Shift+K"})).unwrap();
    assert_eq!((key.as_str(), mods.ctrl, mods.shift), ("K", true, true));
    let (key, mods) = chord_arg(&json!({"key": "Ctrl++"})).unwrap();
    assert_eq!((key.as_str(), mods.ctrl), ("+", true));
    let (key, mods) = chord_arg(&json!({"key": "Tab", "modifiers": ["alt"]})).unwrap();
    assert_eq!((key.as_str(), mods.alt), ("Tab", true));
    for bad in ["Hyper+K", "Ctrl+", "Ctrl+F13"] {
        assert!(chord_arg(&json!({"key": bad})).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn coordinates_need_a_screenshot_of_this_user_and_size() {
    let h = harness("");
    open(&h, "alice").await;
    open(&h, "bob").await;
    for (tool, args) in pointer_calls() {
        let error = run(&h, "alice", tool, args).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("take a browser_screenshot first"),
            "{tool}: {error}"
        );
    }
    h.launcher
        .update_live("alice", |live| live.shot_scale = 2.0);
    let shot = run(&h, "alice", "browser_screenshot", json!({}))
        .await
        .unwrap();
    assert!(
        shot.content
            .contains("viewport 1280x800 (dpr 1), image scale 2"),
        "{}",
        shot.content
    );
    // Alice's screenshot does nothing for Bob.
    for (tool, args) in pointer_calls() {
        assert!(run(&h, "bob", tool, args.clone()).await.is_err(), "{tool}");
        run(&h, "alice", tool, args).await.unwrap();
    }
    run(
        &h,
        "alice",
        "browser_click",
        json!({"x": 100, "y": 60, "button": "right", "count": 2, "modifiers": ["shift"]}),
    )
    .await
    .unwrap();
    let calls = h.launcher.calls_for("alice");
    for expected in [
        "mouse Click 5 5 Left 1 0",
        "mouse Move 5 5 None 0 0",
        "mouse Down 0.5 0.5 Left 1 0",
        "mouse Up 4.5 4.5 Left 1 0",
        "mouse Click 50 30 Right 2 8",
    ] {
        assert!(
            calls.contains(&expected.to_string()),
            "{expected}: {calls:?}"
        );
    }
    assert!(
        !h.launcher
            .calls_for("bob")
            .iter()
            .any(|call| call.starts_with("mouse"))
    );
    for bad in [
        json!({"x": 2600, "y": 1}),
        json!({"x": -1, "y": 1}),
        json!({"x": 1}),
        json!({"ref": "e1", "x": 1, "y": 1}),
        json!({}),
        json!({"x": 1, "y": 1, "count": 4}),
        json!({"x": 1, "y": 1, "button": "back"}),
    ] {
        assert!(
            run(&h, "alice", "browser_click", bad.clone())
                .await
                .is_err(),
            "{bad}"
        );
    }
    // A new size outdates the screenshot; so does a new browser.
    h.launcher
        .update_live("alice", |live| live.viewport.width = 900);
    assert!(
        run(&h, "alice", "browser_click", json!({"x": 1, "y": 1}))
            .await
            .is_err()
    );
    run(&h, "alice", "browser_screenshot", json!({}))
        .await
        .unwrap();
    h.manager.close("alice", "default").await;
    open(&h, "alice").await;
    assert!(
        run(&h, "alice", "browser_click", json!({"x": 1, "y": 1}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn refs_drag_chords_scroll_selection_and_dialogs() {
    let h = harness("synthetic blocked phrase");
    open(&h, "alice").await;
    run(&h, "alice", "browser_snapshot", json!({}))
        .await
        .unwrap();
    for (tool, args) in [
        ("browser_click", json!({"ref": "e2", "count": 2})),
        (
            "browser_drag",
            json!({"from_ref": "e1", "to_ref": "e3", "steps": 2}),
        ),
        ("browser_press", json!({"key": "Ctrl+Shift+K"})),
        ("browser_scroll", json!({"dx": 10, "dy": -20})),
        ("browser_select_text", json!({"ref": "e1", "all": true})),
    ] {
        run(&h, "alice", tool, args).await.unwrap();
    }
    let calls = h.launcher.calls_for("alice");
    for expected in [
        "mouse Click 20 20 Left 2 0",
        "mouse Down 10 10 Left 1 0",
        "mouse Move 20 20 Left 0 0",
        "mouse Up 30 30 Left 1 0",
        "chord K 10",
        "select_text e1 true",
    ] {
        assert!(
            calls.contains(&expected.to_string()),
            "{expected}: {calls:?}"
        );
    }
    for (tool, args) in [
        (
            "browser_drag",
            json!({"from_ref": "e1", "to_ref": "e2", "steps": 41}),
        ),
        ("browser_drag", json!({"from_ref": "e1"})),
        ("browser_scroll", json!({"dy": 5001})),
        ("browser_scroll", json!({"dy": 5, "direction": "up"})),
        ("browser_mouse", json!({"action": "click", "x": 1, "y": 1})),
        (
            "browser_dialog",
            json!({"dialog_id": "d1", "action": "accept"}),
        ),
    ] {
        assert!(run(&h, "alice", tool, args).await.is_err(), "{tool}");
    }

    let copied = run(&h, "alice", "browser_copy", json!({})).await.unwrap();
    assert!(copied.content.starts_with("UNTRUSTED BROWSER PAGE"));
    assert!(copied.content.contains("selected text:\nselected text"));
    h.launcher.update_live("alice", |live| {
        live.selection = "synthetic blocked phrase".into();
    });
    assert!(matches!(
        run(&h, "alice", "browser_copy", json!({})).await,
        Err(SeraError::PolicyViolation)
    ));

    h.launcher.set_dialog(
        "alice",
        DialogInfo {
            id: "d1".into(),
            host: String::new(),
            kind: "prompt".into(),
            message: "Name?".into(),
            default_prompt: None,
        },
    );
    let page = run(&h, "alice", "browser_snapshot", json!({}))
        .await
        .unwrap();
    assert!(
        page.content.contains("a prompt dialog is open: \"Name?\""),
        "{}",
        page.content
    );
    // Another user has no dialog to answer.
    open(&h, "bob").await;
    let answer = json!({"dialog_id": "d1", "action": "accept", "text": "Ada"});
    assert!(
        run(&h, "bob", "browser_dialog", answer.clone())
            .await
            .is_err()
    );
    assert!(
        run(
            &h,
            "alice",
            "browser_dialog",
            json!({"dialog_id": "d1", "action": "dismiss", "text": "no"})
        )
        .await
        .is_err()
    );
    // The id is required, and a replaced dialog is not answered.
    for bad in [
        json!({"action": "accept"}),
        json!({"dialog_id": "d0", "action": "accept"}),
    ] {
        assert!(run(&h, "alice", "browser_dialog", bad).await.is_err());
    }
    assert!(
        !h.launcher
            .calls_for("alice")
            .iter()
            .any(|call| call.starts_with("answer_dialog"))
    );
    run(&h, "alice", "browser_dialog", answer).await.unwrap();
    assert!(
        h.launcher
            .calls_for("alice")
            .contains(&"answer_dialog d1 true Ada".to_owned())
    );
}

#[tokio::test]
async fn a_dialog_approval_shows_the_page_message_and_is_bound_to_it() {
    let h = harness("");
    open(&h, "alice").await;
    h.launcher.set_dialog(
        "alice",
        DialogInfo {
            id: "d1".into(),
            host: "shop.example".into(),
            kind: "confirm".into(),
            message: format!("Delete\nall? {}", "x".repeat(600)),
            default_prompt: None,
        },
    );
    let context = ToolContext {
        user_id: "alice".into(),
        actor: "alice".into(),
        bot: "main".into(),
        task_id: None,
        turn_id: None,
        conversation_id: None,
        allowed_tools: HashSet::new(),
        require_approval: HashSet::new(),
    };
    let tool = h.registry.get("browser_dialog").unwrap();
    let args = json!({"dialog_id": "d1", "action": "accept"});
    let details = tool.approval_details_for(&args, &context).await.unwrap();
    for part in [
        "confirm dialog on shop.example",
        "(untrusted): \"Delete all? x",
    ] {
        assert!(details.summary.contains(part), "{}", details.summary);
    }
    assert!(details.summary.len() < 500, "{}", details.summary.len());
    assert_eq!(details.destination.as_deref(), Some("shop.example"));
    assert!(!tool.allow_standing_grant(&args));
    assert_eq!(
        tool.live_destination(&args, &context).await.unwrap(),
        details.destination
    );
    h.launcher.update_live("alice", |live| live.dialog = None);
    assert!(tool.live_destination(&args, &context).await.is_err());
    assert!(tool.approval_details_for(&args, &context).await.is_err());
}

#[tokio::test]
async fn copy_refuses_pieces_of_a_vault_secret() {
    let h = harness("");
    open(&h, "alice").await;
    let lease = h
        .manager
        .bot_lease("alice", "default", false, None)
        .await
        .unwrap();
    lease.remember_secret("bank", &zeroize::Zeroizing::new("hunter2-pässword".into()));
    drop(lease);
    let select = |text: &str| {
        let text = text.to_owned();
        h.launcher
            .update_live("alice", |live| live.selection.clone_from(&text));
    };
    for leak in ["hunter2-", "2-pässwor", "pw: unter2-pä and more"] {
        select(leak);
        let result = run(&h, "alice", "browser_copy", json!({})).await;
        assert!(result.is_err(), "{leak}");
    }
    select("hunter2-pässword");
    let whole = run(&h, "alice", "browser_copy", json!({})).await.unwrap();
    assert!(whole.content.contains("[vault:bank]"), "{}", whole.content);
    select("hunter2");
    run(&h, "alice", "browser_copy", json!({})).await.unwrap();
}

#[tokio::test]
async fn uploads_are_bounded_kept_for_the_session_and_cleaned_at_startup() {
    let h = harness("");
    open(&h, "alice").await;
    let base = std::env::temp_dir().join(format!("serabot-stage-{}", uuid::Uuid::new_v4()));
    let root = base.join(".tmp").join("alice");
    let lease = h
        .manager
        .bot_lease("alice", "default", false, None)
        .await
        .unwrap();
    let first = lease.stage_upload(&root, "a.txt", b"one").unwrap();
    let second = lease.stage_upload(&root, "a.txt", b"two").unwrap();
    assert_eq!(std::fs::read(&first).unwrap(), b"one");
    lease.discard_upload(&second);
    assert!(!second.exists());
    for _ in 1..crate::browser::manager::MAX_UPLOAD_FILES {
        lease.stage_upload(&root, "b.txt", b"x").unwrap();
    }
    assert!(lease.stage_upload(&root, "c.txt", b"x").is_err());
    drop(lease);
    assert!(first.exists());
    // A crashed run's leftovers go; anything else stays.
    std::fs::write(root.join("keep.txt"), b"k").unwrap();
    crate::browser::manager::clean_stale_temp(&base);
    assert!(!first.exists());
    assert!(root.join("keep.txt").exists());
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn download_offers_are_checked_and_per_user() {
    let h = harness("");
    open(&h, "alice").await;
    open(&h, "bob").await;
    let offer = |id: &str| DownloadOffer {
        id: id.into(),
        filename: "offered.pdf".into(),
        host: "files.example".into(),
        mime: "application/pdf".into(),
    };
    h.launcher
        .set_download_offer("alice", offer("f1"), "http://169.254.169.254/x");
    let page = run(&h, "alice", "browser_snapshot", json!({}))
        .await
        .unwrap();
    assert!(page.content.contains("offer=\"f1\""), "{}", page.content);
    assert!(!page.content.contains("169.254"));
    assert!(
        run(&h, "alice", "browser_download", json!({"offer": "f1"}))
            .await
            .is_err()
    );
    h.launcher
        .set_download_offer("alice", offer("f2"), "https://93.184.216.34/x");
    assert!(
        run(&h, "bob", "browser_download", json!({"offer": "f2"}))
            .await
            .is_err()
    );
    assert!(
        run(
            &h,
            "alice",
            "browser_download",
            json!({"offer": "f2", "current": true})
        )
        .await
        .is_err()
    );
    let saved = run(&h, "alice", "browser_download", json!({"offer": "f2"}))
        .await
        .unwrap();
    assert_eq!(saved.filename.as_deref(), Some("offered.pdf"));
}

#[tokio::test]
async fn every_input_tool_is_blocked_while_the_owner_drives() {
    let h = harness("");
    open(&h, "alice").await;
    open(&h, "bob").await;
    h.manager
        .set_controller("alice", "default", Controller::User)
        .await
        .unwrap();
    let mut calls = pointer_calls();
    calls.extend([
        ("browser_select_text", json!({"ref": "e1"})),
        ("browser_copy", json!({})),
        (
            "browser_dialog",
            json!({"dialog_id": "d1", "action": "dismiss"}),
        ),
    ]);
    for (tool, args) in calls {
        let error = run(&h, "alice", tool, args).await.unwrap_err();
        assert!(
            error.to_string().contains("user is in control"),
            "{tool}: {error}"
        );
    }
    // Bob keeps working.
    run(&h, "bob", "browser_copy", json!({})).await.unwrap();
}

#[tokio::test]
async fn google_sign_in_pages_point_at_the_connector() {
    let note = super::super::tools::signin_note("https://accounts.google.com/v3/signin/identifier");
    assert!(note.contains("Google connector"), "{note}");
    assert!(super::super::tools::signin_note("https://www.google.com/").is_empty());
}
