use serabot_desktop::{BotSummary, Catalog, ProviderStatus};
use serde_json::{Value, json};

use super::{Canary, add};
use crate::app::shell::signed_in;
use crate::app::{App, Scene};
use serabot_desktop::session::Section;

pub const SCENES: &[Scene] = &[
    ("providers", |app| base(app)),
    ("providers-empty", |app| {
        signed_in(app, Section::Providers);
        app.session.state.providers_loaded = true;
    }),
    ("providers-loading", |app| {
        signed_in(app, Section::Providers)
    }),
    ("providers-failed", |app| {
        signed_in(app, Section::Providers);
        app.session.section_load_error = Some("The server did not answer.".into());
    }),
    ("providers-add", |app| {
        base(app);
        app.session.provider.kind = "openai-compatible".into();
        add::open(app);
    }),
    ("providers-account", |app| {
        base(app);
        app.session.open_add_account("work");
    }),
    ("providers-confirm", |app| {
        base(app);
        app.ui.providers.confirm_remove = Some("work".into());
    }),
    ("providers-gateway", |app| {
        base(app);
        app.session.state.providers.truncate(1);
        app.session.state.providers[0] = parse(json!({
            "id": "claude-agent-sdk", "kind": "claude-agent-sdk",
            "models": ["model-large"], "data_egress_approved": true, "managed": true
        }));
        app.session.accounts_ui.gateway_statuses.insert(
            "claude-agent-sdk".into(),
            parse(
                json!({ "reachable": false, "start_error": "The service is not installed yet." }),
            ),
        );
    }),
    ("providers-canary", |app| {
        base(app);
        app.ui.providers.canary.insert(
            "work".into(),
            Canary::Done(Ok(parse(json!({
                "passed": false, "provider": "work", "model": "model-large",
                "checks": [
                    { "name": "boundary", "passed": true, "skipped": false, "detail": "kept" },
                    { "name": "schema", "passed": false, "skipped": false, "detail": "bad field" }
                ]
            })))),
        );
        app.ui.providers.relay = Some(json!({
            "enabled": true,
            "providers": [{ "kind": "openai-compatible", "label": "Custom", "selected": true }]
        }));
    }),
];

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("synthetic scene data")
}

fn providers() -> Vec<ProviderStatus> {
    parse(json!([
        {
            "id": "work", "kind": "openai-compatible",
            "models": ["model-large", "model-small", "model-code", "model-mini", "model-old"],
            "data_egress_approved": true, "managed": true, "model_source": "live",
            "model_count": 5, "status": "ok", "is_default": true,
            "default_model": "model-large",
            "credential": { "configured": true, "own": true },
            "accounts": [
                {
                    "id": "a1", "label": "Team", "auth_kind": "api_key", "status": "ok",
                    "quota": { "state": "ok", "windows": [{ "label": "5h", "used_percent": 37 }] }
                },
                { "id": "a2", "label": "Spare", "auth_kind": "api_key", "status": "needs_reauth" }
            ]
        },
        {
            "id": "local", "kind": "ollama", "models": ["model-local"],
            "data_egress_approved": false, "managed": true
        }
    ]))
}

fn base(app: &mut App) {
    signed_in(app, Section::Providers);
    app.session.state.providers = providers();
    app.session.state.providers_loaded = true;
    let catalog: Catalog = parse(json!({
        "providers": [{ "id": "work", "models": ["model-large", "model-small"], "data_egress_approved": true }],
        "entries": [
            { "provider": "work", "model": "model-large", "data_egress_approved": true,
              "name": "Model Large", "thinking": ["low", "high"] },
            { "provider": "work", "model": "model-small", "data_egress_approved": true }
        ],
        "selection": { "provider": "work", "model": "model-large" },
        "thinking": { "level": "low", "levels": ["low", "high"] }
    }));
    app.session.state.draft = catalog.selection.clone();
    app.session.state.catalog = Some(catalog);
    let bot: BotSummary = parse(json!({
        "id": "analyst", "display_name": "Analyst", "role": "analyst", "enabled": true,
        "live": true, "tools": [], "skills": []
    }));
    app.session.state.listed_bots = vec![bot];
    app.session.select_route_bot("analyst");
}
