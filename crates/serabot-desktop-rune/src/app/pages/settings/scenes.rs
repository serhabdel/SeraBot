//! Named states for snapshots and tests. Every value here is made up.

use rune::TextEdit;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use serabot_desktop::session::{Section, SettingsSection};

use super::Confirm;
use crate::app::{App, Scene, shell};

fn de<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("scene data matches the type")
}

fn base(app: &mut App, section: SettingsSection, admin: bool) {
    shell::signed_in(app, Section::Settings);
    app.session.settings_section = section;
    app.session.server = "https://serabot.example.invalid".into();
    app.session.state.version = "0.75.5".into();
    app.session.state.user = Some(de(json!({
        "id": "u1",
        "email": "rowan@example.invalid",
        "display_name": "Rowan Vale",
        "role": if admin { "admin" } else { "member" },
        "session_expires_at": "2027-01-20T10:00:00Z",
    })));
}

fn bots(app: &mut App) {
    app.session.state.listed_bots = vec![
        de(
            json!({"id":"main","role":"main","enabled":true,"live":true,"tools":[],"skills":[],
                   "require_approval":["mail_send"]}),
        ),
        de(
            json!({"id":"scribe","role":"worker","enabled":true,"live":true,"tools":[],"skills":[],
                   "require_approval":["mail_send","local_write"]}),
        ),
    ];
    app.session.state.bots_loaded = true;
}

fn limits(app: &mut App) {
    app.session.state.turn_limits = Some(de(json!({
        "max_tool_calls_per_turn": 40,
        "max_tool_rounds": 12,
        "default": {"max_tool_calls_per_turn": 30, "max_tool_rounds": 10},
        "ceiling": {"max_tool_calls_per_turn": 100, "max_tool_rounds": 30},
        "overridden": true,
    })));
}

fn safety(app: &mut App) {
    base(app, SettingsSection::Safety, false);
    limits(app);
    app.session.state.approvals_loaded = true;
    app.session.state.approvals = vec![
        de(
            json!({"id":"a1","action_id":"x1","tool":"mail_send","risk_tier":"elevated",
            "summary":"Send a note to team@example.invalid about Friday\nPayload: {\"to\":\"team@example.invalid\"}",
            "expires_at":"2099-01-01T00:00:00Z"}),
        ),
        de(
            json!({"id":"a2","action_id":"x2","tool":"web_fetch","summary":"Read https://example.invalid/pricing",
            "expires_at":"2099-01-01T00:00:00Z"}),
        ),
    ];
    app.session.state.standing_grants_loaded = true;
    app.session.state.standing_grants.supported = true;
    app.session.state.standing_grants.grants =
        vec![serabot_desktop::standing_grants::StandingGrantRow {
            id: "g1".into(),
            tool: "web_fetch".into(),
            canonical_hash: "abcdef0123456789".into(),
            destination: Some("example.invalid".into()),
            created_at: "2026-12-01T09:00:00Z".into(),
            active: true,
        }];
    let mut data = app.ui.settings.remote.lock();
    data.boundaries = Some(vec![de(json!({"id":"r1","name":"No outside mail",
        "enabled":true,"bot_pattern":"*","tool_pattern":"mail_send","action":"require_approval","hit_count":3}))]);
    data.evals = Some(vec![de(
        json!({"id":"e1","name":"Never delete mail","bot":"main",
        "tool":"mail_delete","args":{},"expected_decision":"deny","last_passed":true}),
    )]);
    data.triage = Some(de(
        json!({"counts":{"critical":1,"elevated":0,"standard":0},
        "items":[{"id":"t1","channel":"mail","subject":"Contract question from Imre","snippet":"Can you confirm the date?","urgency":"critical"}]}),
    ));
    data.budget = Some(de(
        json!({"status":"warning","spent_cents":2100,"budget_cents":2500,"percent":84.0,
        "policy":{"mode":"alert_only","monthly_budget_cents":2500}}),
    ));
}

fn tools(app: &mut App) {
    base(app, SettingsSection::Tools, false);
    let mut data = app.ui.settings.remote.lock();
    data.proposals = Some(vec![de(
        json!({"id":"p1","slug":"weekly-summary","name":"Weekly summary",
        "description":"Gather the week's notes into one page.","body":"# Weekly summary\nCollect notes.",
        "rationale":"You asked for this three times.","source_bot":"main"}),
    )]);
    data.python = Some(de(
        json!({"enabled":true,"ready":true,"python_version":"3.12.4",
        "allow_dynamic_packages":true,"block_network":true,"default_packages":["pypdf","openpyxl"]}),
    ));
    data.custom_tools = Some(vec![de(
        json!({"slug":"lookup_item","name":"Look up an item","kind":"python",
        "enabled":true,"config":{"script":"def run(args, ctx):\n    return {}\n","timeout_secs":30},
        "parameters_schema":{"type":"object"}}),
    )]);
    data.prompts = Some(vec![de(
        json!({"id":"q1","slash":"weekly","title":"Weekly report","body":"Write it."}),
    )]);
}

fn members(app: &mut App) {
    base(app, SettingsSection::Members, true);
    let mut data = app.ui.settings.remote.lock();
    data.users = Some(vec![
        de(
            json!({"id":"u1","display_name":"Rowan Vale","role":"admin","status":"active","created_at":"2026-03-02T00:00:00Z"}),
        ),
        de(
            json!({"id":"u2","email":"imre@example.invalid","role":"member","status":"active","created_at":"2026-05-11T00:00:00Z"}),
        ),
    ]);
    data.invites = Some(de(
        json!({"auth_enabled":true,"max_users":10,"user_count":2,
        "invites":[{"id":"i1","label":"For Noor","uses_total":1,"uses_left":1,"status":"active","expires_at":"2027-01-02T00:00:00Z"}]}),
    ));
    data.provider_grants = Some(vec![de(
        json!({"grantee":"u2","provider":"openai","active":true}),
    )]);
    data.invite_code = Some("EXAMPLE-CODE-1234".into());
}

fn folders(app: &mut App) {
    base(app, SettingsSection::LocalFolders, false);
    bots(app);
    app.session.local_folders = vec![de(
        json!({"id":"notes","path":"C:\\Example\\Notes","mode":"read","bots":{"mode":"all"}}),
    )];
    app.ui.settings.remote.lock().relay = Some(json!({"enabled":true,"providers":[
        {"kind":"google-antigravity","label":"Google Antigravity","selected":true},
        {"kind":"openai","label":"OpenAI","selected":false}]}));
}

fn voice(app: &mut App) {
    base(app, SettingsSection::Voice, false);
    let voice = &mut app.session.voice;
    voice.loaded = true;
    voice.stt_ready = true;
    voice.stt_model = "example-transcribe".into();
    voice.tts_model = "example-speech".into();
    voice.tts_detail = Some("Add a voice id to turn voice replies on.".into());
    voice.reply_mode = "text".into();
    voice.max_speech_chars = 1200;
}

fn audit(app: &mut App) {
    base(app, SettingsSection::Audit, true);
    app.ui.settings.remote.lock().audit = Some(vec![
        de(
            json!({"id":"1","actor":"u1","event":"approval.decided","tool":"mail_send","at":"2026-12-20T14:05:00Z"}),
        ),
        de(
            json!({"id":"2","actor":"u2","event":"tool.executed","tool":"web_fetch","at":"2026-12-20T13:40:00Z"}),
        ),
    ]);
}

fn admin(app: &mut App) {
    base(app, SettingsSection::Admin, true);
    bots(app);
    app.session.state.audio_enabled = Some(true);
    app.session.state.firecrawl_enabled = Some(false);
    app.session.audio.enabled = true;
    app.session.audio.transcription_model = "example-transcribe".into();
    app.session.status.status = Some(de(
        json!({"ok":true,"policy_version":"7","pending_tasks":2,"pending_approvals":1,
        "approvals":[{"id":"a1","tool":"mail_send"}]}),
    ));
}

pub const SCENES: &[Scene] = &[
    ("settings", |app| base(app, SettingsSection::Account, false)),
    ("settings-empty", |app| {
        base(app, SettingsSection::LocalFolders, false)
    }),
    ("settings-appearance", |app| {
        base(app, SettingsSection::Appearance, false)
    }),
    ("settings-notifications", |app| {
        base(app, SettingsSection::Notifications, false)
    }),
    ("settings-chat", |app| {
        base(app, SettingsSection::Chat, false);
        limits(app);
    }),
    ("settings-unsaved", |app| {
        base(app, SettingsSection::Chat, false);
        limits(app);
        app.session.mark_settings_dirty(SettingsSection::Chat, true);
    }),
    ("settings-loading", |app| {
        base(app, SettingsSection::Chat, false)
    }),
    ("settings-failed", |app| {
        base(app, SettingsSection::Chat, false);
        app.session.state.turn_limits_error = Some("The server did not answer.".into());
    }),
    ("settings-voice", voice),
    ("settings-computer", |app| {
        base(app, SettingsSection::ComputerControl, false);
        bots(app);
    }),
    ("settings-folders", folders),
    ("settings-telegram", |app| {
        base(app, SettingsSection::Telegram, false);
        app.session.telegram.loaded = true;
        app.session.telegram.status = Some(de(json!({"enabled":true,"linked":false})));
        app.session.telegram.link = Some(de(json!({"code":"EXAMPLE42"})));
    }),
    ("settings-websearch", |app| {
        base(app, SettingsSection::WebSearch, true);
        app.session.state.connectors_loaded = true;
        app.session.state.connectors = vec![
            de(
                json!({"id":"tavily","kind":"search","enabled":true,"secrets":{"api_key":{"configured":true}}}),
            ),
            de(json!({"id":"firecrawl","kind":"search","enabled":false})),
        ];
    }),
    ("settings-tools", tools),
    ("settings-safety", safety),
    ("settings-members", members),
    ("settings-audit", audit),
    ("settings-admin", admin),
    ("settings-about", |app| {
        base(app, SettingsSection::About, false)
    }),
    ("settings-dialog", |app| {
        base(app, SettingsSection::Account, false);
        app.ui.settings.confirm = Some(Confirm::SignOut);
    }),
    ("settings-search", |app| {
        base(app, SettingsSection::Account, false);
        app.ui.settings.search = TextEdit::new("zzzz");
    }),
];
