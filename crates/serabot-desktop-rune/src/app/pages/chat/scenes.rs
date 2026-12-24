//! Synthetic chats for snapshots and tests. Every name, file and address is invented.

use serabot_desktop::chat_failure::{ChatAction, ChatFailure};
use serabot_desktop::preview::{ArtifactPreview, PreviewKind, PreviewVisual, SheetVisual};
use serabot_desktop::runs::{Handoff, Hold};
use serabot_desktop::session::Section;
use serabot_desktop::{DocumentChunk, Selection};
use serde_json::{Value, json};

use super::{Find, Popup, helpers, md, room_mut};
use crate::app::{App, Scene, shell};

const MAIN: &str = "dir:main";
const REPORT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHEET: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("synthetic scene data")
}

fn at(time: &str) -> String {
    format!("{}T{time}:00Z", helpers::today())
}

fn message(id: &str, role: &str, content: &str, created_at: &str, turn: Option<&str>) -> Value {
    json!({
        "id": id, "role": role, "content": content, "created_at": created_at,
        "name": null, "bot": (role == "assistant").then_some("main"),
        "attachments": [], "limit_reached": false, "turn_id": turn,
    })
}

const LONG_REPLY: &str = "The March numbers are in. Three things stand out:\n\n\
1. **Bookings rose 12%**, mostly from returning guests [cite:doc-harbor:3].\n\
2. The weekend rate held, so there is no reason to cut it.\n\
3. Two rooms were closed for repairs on 9 days.\n\n\
| Week | Nights | Rate |\n|---|---:|---:|\n| 10 | 41 | 118 |\n| 11 | 46 | 121 |\n| 12 | 52 | 121 |\n\n\
You can rebuild the table with this:\n\n\
```python\nimport csv\n\nwith open(\"march.csv\") as source:\n    nights = sum(int(row[\"nights\"]) for row in csv.DictReader(source))\nprint(nights)\n```\n\n\
> Repairs end on Friday, so April should start with every room open.\n";

/// A member with two bots, signed in, nothing written yet.
fn base(app: &mut App) {
    shell::signed_in(app, Section::Chat);
    let state = &mut app.session.state;
    state.history_loaded = true;
    state.conversations_loaded = true;
    state.bots_loaded = true;
    state.listed_bots = from(json!([
        {"id": "main", "role": "orchestrator", "enabled": true, "live": true,
         "display_name": "Sera", "title": "Assistant", "avatar": "S", "tools": [], "skills": []},
        {"id": "analyst", "role": "specialist", "enabled": true, "live": true,
         "display_name": "Ledger", "title": "Analyst", "avatar": "L", "tools": [], "skills": []},
        {"id": "writer", "role": "specialist", "enabled": true, "live": false,
         "display_name": "Quill", "title": "Writer", "avatar": "Q", "tools": [], "skills": []},
    ]));
    state.conversations = from(json!([
        {"id": MAIN, "kind": "direct", "title": "Sera", "created_at": "2026-03-01T08:00:00Z",
         "updated_at": at("09:20"), "accepts_turns": true},
        {"id": "room:harbor", "kind": "room", "title": "Harbor team",
         "created_at": "2026-03-01T08:00:00Z", "updated_at": at("09:00"), "accepts_turns": true},
        {"id": "archive-log", "kind": "direct", "title": "Import log",
         "created_at": "2026-03-01T08:00:00Z", "updated_at": at("08:00"), "accepts_turns": false},
    ]));
    let selection = json!({"provider": "northwind", "model": "nova-large-4"});
    state.catalog = Some(from(json!({
        "providers": [
            {"id": "northwind", "models": ["nova-large-4", "nova-mini-4"], "data_egress_approved": true},
            {"id": "bluefin", "models": ["reef-2-pro"], "data_egress_approved": true},
        ],
        "entries": [
            {"provider": "northwind", "model": "nova-large-4", "data_egress_approved": true,
             "name": "Nova Large 4", "context_length": 200_000, "tags": ["vision"],
             "thinking": ["low", "medium", "high"]},
            {"provider": "northwind", "model": "nova-mini-4", "data_egress_approved": true,
             "name": "Nova Mini 4", "context_length": 128_000},
            {"provider": "bluefin", "model": "reef-2-pro", "data_egress_approved": true,
             "name": "Reef 2 Pro", "context_length": 1_000_000},
        ],
        "selection": selection,
        "thinking": {"level": "medium", "levels": ["low", "medium", "high"]},
    })));
    state.draft = from::<Selection>(selection);
    app.session.conversation = MAIN.to_owned();
    app.session.state.turns.reset(MAIN);
}

fn step(turn: &str, call: &str, label: &str, tool: &str, phase: &str) -> Value {
    json!({
        "task_id": format!("task-{turn}"), "turn_id": turn, "conversation_id": MAIN,
        "call_id": call, "label": label, "tool": tool, "icon": "search", "phase": phase,
        "duration_ms": 1_400, "input_summary": "Harbor report, March",
        "result_summary": "4 passages found",
    })
}

/// Two days of talk with a table, code, a citation, a file and a trace.
fn talk(app: &mut App) {
    base(app);
    let state = &mut app.session.state;
    state.messages = from(json!([
        message(
            "m1",
            "user",
            "Can you keep an eye on the harbor bookings?",
            "2026-03-04T16:02:00Z",
            None
        ),
        message(
            "m2",
            "assistant",
            "Yes. I will read the report every Monday and tell you what changed.",
            "2026-03-04T16:02:20Z",
            None
        ),
        message(
            "m3",
            "user",
            "What changed in March?",
            &at("09:12"),
            Some("t1")
        ),
        message("m4", "assistant", LONG_REPLY, &at("09:13"), Some("t1")),
    ]));
    state.messages[2].attachments = from(json!([
        {"id": "f1", "filename": "march.csv", "mime": "text/csv", "size_bytes": 18_432, "is_image": false}
    ]));
    state.pins = from(json!([
        {"id": "m2", "role": "assistant", "created_at": "2026-03-04T16:02:20Z",
         "content": "Yes. I will read the report every Monday and tell you what changed."}
    ]));
    for (kind, payload) in [
        (
            "turn.context",
            json!({"turn_id": "t1", "conversation_id": MAIN,
            "prompt_chars_est": 88_000, "window": 200_000, "percent": 11, "active_packs": ["office"]}),
        ),
        (
            "turn.step",
            step("t1", "c1", "searching your documents", "rag_search", "done"),
        ),
        (
            "turn.memory",
            json!({"turn_id": "t1", "conversation_id": MAIN, "task_id": "task-t1",
            "recalled": [{"id": "k1", "kind": "fact", "origin": "explicit",
                          "excerpt": "Weekly numbers start on Monday"}],
            "recalled_total": 1}),
        ),
    ] {
        state.turns.apply(kind, &payload);
    }
}

fn library(app: &mut App) {
    app.session.state.library = from(json!([
        {"action_id": "a1", "tool": "docx_build", "hash": REPORT, "filename": "harbor-march.docx",
         "title": "Harbor report, March",
         "mime": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
         "created_at": at("09:13")},
        {"action_id": "a2", "tool": "xlsx_build", "hash": SHEET, "filename": "harbor-march.xlsx",
         "title": "Nights by week",
         "mime": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
         "created_at": at("09:13")},
    ]));
}

fn task(app: &mut App, status: &str) {
    app.session.state.task = Some(from(json!({
        "id": "task-t2", "kind": "chat", "bot": "main", "status": status,
    })));
}

/// A question asked, its reply still being worked on.
fn running(app: &mut App) {
    talk(app);
    app.session.state.messages.push(from(message(
        "m5",
        "user",
        "Compare that with last year and make a chart.",
        &at("09:20"),
        Some("t2"),
    )));
    task(app, "running");
    for (call, label, tool, phase) in [
        ("c1", "searching your documents", "rag_search", "done"),
        ("c2", "building the chart", "xlsx_build", "running"),
    ] {
        app.session
            .state
            .activity
            .apply("turn.step", &step("t2", call, label, tool, phase));
    }
}

fn approvals(app: &mut App) {
    running(app);
    task(app, "awaiting_approval");
    app.session.state.approvals_loaded = true;
    app.session.state.approvals = from(json!([
        {"id": "ap1", "action_id": "act1", "tool": "mail_send", "risk_tier": "critical",
         "summary": "Send an email to noor@example.invalid with the March summary\nPayload: {\"to\":\"noor@example.invalid\",\"subject\":\"Harbor, March\"}",
         "expires_at": "2099-01-01T00:00:00Z"},
    ]));
}

fn handoffs(app: &mut App) {
    let run = |id: &str, bot: &str, status: &str| Handoff {
        id: id.into(),
        parent_task_id: "task-t2".into(),
        child_task_id: format!("child-{id}"),
        to_bot: bot.into(),
        status: status.into(),
        ..Handoff::default()
    };
    let board = &mut app.session.state.runs;
    board.set_ledger(vec![
        run("h1", "analyst", "running"),
        run("h2", "writer", "failed_resumable"),
    ]);
    board.holds = vec![Hold {
        provider: "bluefin".into(),
        account_id: String::new(),
        model: "reef-2-pro".into(),
        kind: "rate_limit".into(),
        until: "2099-01-01T00:00:00Z".into(),
    }];
}

fn type_draft(app: &mut App, text: &str) {
    app.session.replace_composer(text.to_owned());
}

pub const SCENES: &[Scene] = &[
    ("chat", talk),
    ("chat-empty", base),
    ("chat-loading", |app| {
        base(app);
        app.session.state.history_loaded = false;
    }),
    ("chat-failed-load", |app| {
        base(app);
        app.session.state.history_loaded = false;
        app.session.state.history_failed = true;
    }),
    ("chat-read-only", |app| {
        base(app);
        app.session.conversation = "archive-log".into();
    }),
    ("chat-running", |app| {
        running(app);
        handoffs(app);
        type_draft(app, "Also add the repair days");
        app.session.queue_composer();
        type_draft(app, "And send it to @analyst");
    }),
    ("chat-streaming", |app| {
        running(app);
        app.session.state.messages.push(from(message(
            "m6",
            "assistant",
            "March beat last year in every week. Here is the start of the chart code:\n\n```python\nimport csv\nweeks = [10, 11,",
            &at("09:21"),
            Some("t2"),
        )));
    }),
    ("chat-approval", approvals),
    ("chat-question", |app| {
        running(app);
        app.session.state.cards = from(json!([
            {"id": "q1", "conversation_id": MAIN, "bot": "main", "kind": "question",
             "status": "pending", "created_at": at("09:21"),
             "payload": {"question": "Which year should the chart compare with?",
                         "options": ["2025", "2024", "Both"], "allow_free_text": true}},
            {"id": "q2", "conversation_id": MAIN, "bot": "main", "kind": "secret_request",
             "status": "pending", "created_at": at("09:21"),
             "payload": {"purpose": "save", "name": "harbor-portal", "kind": "password",
                         "username": "ada", "domains": ["harbor.example.invalid"],
                         "reason": "Read the booking portal."}},
        ]));
    }),
    ("chat-failed", |app| {
        running(app);
        task(app, "failed");
        app.session.state.chat_failure = Some(ChatFailure {
            message: "The connection dropped before the message was sent.".into(),
            action: ChatAction::Retry,
        });
    }),
    ("chat-review", |app| {
        running(app);
        task(app, "needs_review");
    }),
    ("chat-files", |app| {
        talk(app);
        library(app);
    }),
    ("chat-preview", |app| {
        talk(app);
        library(app);
        app.session.state.preview_dock_hash = Some(SHEET.into());
        app.session.state.doc_previews.insert(
            SHEET.into(),
            Some(ArtifactPreview {
                content_type: "application/json".into(),
                text: None,
                image_b64: None,
                kind: Some(PreviewKind::Sheet),
                filename: Some("harbor-march.xlsx".into()),
                title: Some("Nights by week".into()),
                size_bytes: Some(9_216),
                truncated: true,
                visual: PreviewVisual::Xlsx {
                    sheets: vec![SheetVisual {
                        name: "March".into(),
                        range: "A1:C4".into(),
                        rows: [
                            ["Week", "Nights", "Rate"],
                            ["10", "41", "118"],
                            ["11", "46", "121"],
                            ["12", "52", "121"],
                        ]
                        .iter()
                        .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
                        .collect(),
                        truncated: false,
                    }],
                },
            }),
        );
    }),
    ("chat-source", |app| {
        talk(app);
        app.ui.chat.citation = Some(md::Citation::answered(
            "doc-harbor",
            3,
            Ok(from::<DocumentChunk>(json!({
                "document_id": "doc-harbor", "document_title": "Harbor bookings, first quarter",
                "document_sha256": REPORT, "chunk_id": "c3", "chunk_idx": 3, "page": 4,
                "total_chunks": 18,
                "preceding_text": "February closed level with the year before.",
                "text": "Bookings in March rose 12% to 139 nights. Returning guests made two thirds of them.",
                "following_text": "Two rooms were closed for repairs.",
            }))),
        ));
    }),
    ("chat-model", |app| {
        talk(app);
        room_mut(app).popup = Some(Popup::Model);
    }),
    ("chat-menu", |app| {
        talk(app);
        room_mut(app).popup = Some(Popup::More);
    }),
    ("chat-history", |app| {
        talk(app);
        room_mut(app).popup = Some(Popup::History);
    }),
    ("chat-find", |app| {
        talk(app);
        room_mut(app).find = Some(Find {
            query: rune::TextEdit::new("march"),
            index: 0,
        });
    }),
    ("chat-rename", |app| {
        talk(app);
        let room = room_mut(app);
        room.popup = Some(Popup::Rename);
        room.rename = rune::TextEdit::new("Harbor bookings");
    }),
    ("chat-shortcuts", |app| {
        talk(app);
        room_mut(app).popup = Some(Popup::Shortcuts);
    }),
    ("chat-auto-approve", |app| {
        talk(app);
        app.session.auto_approve_confirming = true;
    }),
    ("chat-suggestions", |app| {
        talk(app);
        type_draft(app, "Ask @");
    }),
    ("chat-secret", |app| {
        talk(app);
        // Shaped like a key, and not one.
        type_draft(app, &format!("Use sk-{} for this", "a1B2".repeat(12)));
        app.session.composer_files = from(json!([
            {"id": "f2", "filename": "rates-2026.pdf", "mime": "application/pdf",
             "size_bytes": 482_000, "is_image": false}
        ]));
    }),
    ("chat-group", |app| {
        talk(app);
        app.session.conversation = "room:harbor".into();
        app.session.state.team = Some(from(json!({
            "conversation_id": "room:harbor", "mode": "selected",
            "members": [{"bot": "main", "role": "orchestrator", "enabled": true, "live": true},
                        {"bot": "analyst", "role": "specialist", "enabled": true, "live": true}],
            "rules": "Answer in one paragraph and name your source.",
        })));
        app.session.state.team_loaded = true;
        app.session.team_rules_draft = "Answer in one paragraph and name your source.".into();
        app.session.bot_settings.open = true;
        app.session.bot_settings.bot = None;
    }),
];
