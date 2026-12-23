//! Synthetic states of the Integrations page, for snapshots and tests.

use serabot_desktop::integrations::Tab;
use serabot_desktop::session::Section;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::signed_in;
use crate::app::{App, Scene};

pub const SCENES: &[Scene] = &[
    ("integrations", normal),
    ("integrations-empty", empty),
    ("integrations-loading", |app| {
        signed_in(app, Section::Integrations)
    }),
    ("integrations-failed", |app| {
        signed_in(app, Section::Integrations);
        app.session.section_load_error =
            Some("The server did not answer. Try again in a moment.".into());
    }),
    ("integrations-market", |app| {
        normal(app);
        app.ui.integrations.tab = Tab::Marketplace;
    }),
    ("integrations-plugin", |app| {
        normal(app);
        app.ui.integrations.tab = Tab::Marketplace;
        app.session.marketplace_open = Some("notes-demo".into());
        app.session.state.marketplace_detail = Some(parse(plugin()));
    }),
    ("integrations-bots", |app| {
        normal(app);
        app.ui.integrations.tab = Tab::Bots;
    }),
    ("integrations-composio", |app| {
        normal(app);
        app.ui.integrations.tab = Tab::Composio;
        let flow = &mut app.session.panel.composio;
        flow.loaded = true;
        flow.apps = vec![
            parse(json!({"slug":"demo-chat","name":"Demo Chat","description":"Send messages."})),
            parse(
                json!({"slug":"demo-code","name":"Demo Code","description":"Read repositories."}),
            ),
        ];
        flow.accounts = vec![parse(
            json!({"id":"acct-1","toolkit":"demo-chat","status":"ACTIVE"}),
        )];
    }),
    ("integrations-connector", |app| {
        normal(app);
        app.session.integration_open = Some("google_drive".into());
    }),
    ("integrations-mail", |app| {
        normal(app);
        app.session.integration_open = Some("mail".into());
    }),
    ("integrations-whatsapp", |app| {
        normal(app);
        app.session.integration_open = Some("whatsapp_personal".into());
        app.ui.integrations.whatsapp.status = Some(json!({
            "enabled": true,
            "status": "pairing",
            "pairing": {"code": "ABCD-1234"},
            "allowlist": ["10000000000@s.whatsapp.net"],
        }));
    }),
    ("integrations-confirm", |app| {
        normal(app);
        app.session.integration_open = Some("notion".into());
        app.ui.integrations.confirm = Some(super::Confirm::Disconnect("notion".into()));
    }),
];

fn parse<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("synthetic scene data")
}

fn empty(app: &mut App) {
    signed_in(app, Section::Integrations);
    app.session.state.connectors_loaded = true;
    app.session.state.marketplace_loaded = true;
}

fn normal(app: &mut App) {
    empty(app);
    app.session.state.user = Some(parse(json!({
        "id": "u1", "email": "owner@example.invalid", "name": "Demo Owner", "role": "admin"
    })));
    app.session.state.connectors = parse(json!([
        {"id":"onedrive","kind":"onedrive","enabled":true,"connected":true},
        {"id":"notion","kind":"notion","enabled":true,
         "personal":{"state":"connected","account":"demo@example.invalid"}},
        {"id":"google_drive","kind":"google_drive","enabled":true,
         "personal":{"state":"ready"}},
        {"id":"tavily","kind":"tavily","enabled":false,"secrets":{"api_key":{"configured":false}}},
        {"id":"composio","kind":"composio","enabled":true,"connected":true}
    ]));
    app.session.state.marketplace = parse(json!([
        {"slug":"notes-demo","name":"Notes demo","tagline":"Search and write team notes.",
         "category":"Productivity","version":"1.0.0","installed":true,"enabled":true,"status":"enabled"},
        {"slug":"tracker-demo","name":"Tracker demo","tagline":"Follow issues and releases.",
         "category":"Developer tools","version":"0.3.0","installed":false,"enabled":false,"status":"available"}
    ]));
    app.session.state.shipped_bots = parse(json!([
        {"id":"main","title":"Main","role":"orchestrator","installed":true,"enabled":true,
         "description":"Routes work to the rest of the team."},
        {"id":"analyst","title":"Analyst","role":"specialist","installed":true,"enabled":true},
        {"id":"writer","title":"Writer","role":"specialist","installed":false,
         "description":"Drafts documents."}
    ]));
    app.session.state.shipped_loaded = true;
    app.session.telegram.status = Some(parse(json!({"enabled":true,"linked":false})));
    app.session.telegram.loaded = true;
    app.session.mcp_ui.github = Some(parse(json!({"state":"ready","configured":true})));
    app.ui.integrations.mail.status = Some(Ok(parse(json!({
        "connected": true,
        "username": "demo@example.invalid",
        "accounts": [{
            "account": "work", "username": "demo@example.invalid",
            "smtp_host": "smtp.example.invalid", "imap_host": "imap.example.invalid",
            "from_name": "Demo Owner"
        }]
    }))));
    app.ui.integrations.social.status = Some(Ok(parse(json!({
        "profile":"social","profile_exists":true,"session_active":false,
        "assigned_bots":[],"platforms":[{"id":"linkedin","state":"signed_in"}]
    }))));
    app.ui.integrations.mcp.list = Some(Ok(vec![parse(json!({
        "slug":"docs_demo","name":"Docs demo","url":"https://mcp.example.invalid/mcp",
        "has_api_key":true,"enabled":true
    }))]));
}

fn plugin() -> Value {
    json!({"plugin": {
        "slug":"notes-demo","name":"Notes demo","tagline":"Search and write team notes.",
        "description":"Lets your bots read and update notes you share with them.",
        "category":"Productivity","version":"1.0.0","installed":true,"enabled":true,
        "status":"enabled",
        "prompts":[{"id":"p1","text":"What did we decide last week?"}],
        "apps":[{"id":"notes","multiple_accounts":true,"name":"Notes","transport":"http",
                 "auth":[{"id":"oauth","kind":"oauth","fields":[]}]}],
        "permissions":{"egress":["mcp.notes.test"]},
        "website_url":"https://notes.test","privacy_policy_url":null,"terms_url":null,
        "accounts":[{"account_id":"default","label":"Team","state":"ready"}]
    }})
}
