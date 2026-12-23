//! A busy day, and a quiet one.

use serabot_desktop::session::Section;
use serde_json::json;

use crate::app::pages::tasks;
use crate::app::{App, shell};

pub(super) fn full(app: &mut App) {
    shell::signed_in(app, Section::Home);
    tasks::scenes::fill(app);
    let state = &mut app.session.state;
    state.user = serde_json::from_value(json!({
        "id": "u1", "email": "amina@example.invalid", "display_name": "Amina", "role": "member",
    }))
    .ok();
    state.approvals = serde_json::from_value(json!([
        {"id": "a1", "action_id": "x1", "tool": "mail_send", "risk_tier": "high",
         "summary": "Send the quarterly summary to team@example.invalid\nPayload: {}",
         "expires_at": "2030-01-01T00:00:00Z"},
        {"id": "a2", "action_id": "x2", "tool": "project_check", "summary": "Run the project check",
         "expires_at": "2030-01-01T00:00:00Z"},
    ]))
    .unwrap_or_default();
    state.approvals_loaded = true;
    state.conversations = serde_json::from_value(json!([
        {"id": "c1", "kind": "direct", "title": "Budget planning", "created_at": "2026-01-01T00:00:00Z",
         "updated_at": "2026-01-02T00:00:00Z", "accepts_turns": true,
         "last_message": {"role": "assistant", "text": "I drafted the three scenarios you asked for, with the assumptions listed under each one so you can change them."}},
        {"id": "c2", "kind": "direct", "title": "Weekly reading list", "created_at": "2026-01-01T00:00:00Z",
         "updated_at": "2026-01-01T00:00:00Z", "accepts_turns": true},
    ]))
    .unwrap_or_default();
    state.conversations_loaded = true;
    state.usage = serde_json::from_value(json!({
        "totals": {"calls": 1280, "prompt_tokens": 900000, "completion_tokens": 120000,
                   "total_tokens": 1020000},
    }))
    .ok();
    state.providers = serde_json::from_value(json!([
        {"id": "anthropic", "kind": "anthropic", "accounts": [
            {"id": "acc1", "label": "Personal plan", "quota": {"state": "ok", "windows": [
                {"label": "5h", "used_percent": 82}]}},
        ]},
    ]))
    .unwrap_or_default();
    let mut data = app.ui.home.remote.lock();
    data.mail_unread = Some(3);
    data.overview = serde_json::from_value(json!({
        "pending_approvals": 2,
        "paused_routines": [{"name": "watch_1", "consecutive_failures": 3,
                             "paused_reason": "The feed could not be read."}],
        "pending_skill_proposals": 1, "active_boundaries": 4, "boundary_hits": 12,
        "custom_tools_enabled": 2, "python_ready": true,
    }))
    .ok();
    data.triage = serde_json::from_value(json!({
        "items": [
            {"id": "m1", "channel": "mail", "source_id": "billing@example.invalid",
             "subject": "Payment reminder due Friday",
             "snippet": "The invoice attached is due at the end of the week, please confirm the amount.",
             "urgency": "critical"},
            {"id": "w1", "channel": "whatsapp", "source_id": "Project group",
             "subject": "Can you confirm the time?", "snippet": "We are holding the room until noon.",
             "urgency": "elevated"},
        ],
        "counts": {"critical": 1, "elevated": 1, "standard": 0}, "total": 2,
    }))
    .ok();
    data.trackers = serde_json::from_value(json!([
        {"id": "w1", "channel": "mail", "source_id": "partner@example.invalid",
         "due_at": 1_800_000_000, "status": "waiting"},
    ]))
    .unwrap_or_default();
}

pub(super) fn empty(app: &mut App) {
    shell::signed_in(app, Section::Home);
    app.session.state.approvals_loaded = true;
    app.session.state.tasks_loaded = true;
    app.session.state.conversations_loaded = true;
    let mut data = app.ui.home.remote.lock();
    data.overview = Some(Default::default());
    data.triage = Some(Default::default());
}
