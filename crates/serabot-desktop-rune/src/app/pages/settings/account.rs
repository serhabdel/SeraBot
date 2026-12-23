//! Account (with workspace export and import), Admin and About.

use std::path::PathBuf;

use rune::{El, FileDialogOptions, TextEdit, Tx, col, row};
use rune_kit::{ButtonVariant, Kit};

use serabot_desktop::session::SettingsSection;

use super::ui::{self, Tone};
use super::{Confirm, open, watch};
use crate::app::App;

const IMPORT_MODES: [(&str, &str); 3] = [
    ("skip", "Skip"),
    ("rename", "Keep both"),
    ("overwrite", "Overwrite"),
];

#[derive(Default)]
pub struct Forms {
    import_mode: usize,
    audio_transcription: TextEdit,
    audio_understanding: TextEdit,
}

pub fn account(app: &App, k: &Kit) -> Vec<El> {
    let session = &app.session;
    let mut identity = Vec::new();
    match &session.state.user {
        Some(user) => {
            identity.push(ui::kv(k, "Signed in as", user.label()));
            if !user.email.is_empty() {
                identity.push(ui::kv(k, "Email", user.email.clone()));
            }
            if let Some(until) = &user.session_expires_at {
                identity.push(ui::kv(
                    k,
                    "This session ends",
                    until.get(..10).unwrap_or(until).to_owned(),
                ));
            }
        }
        None => identity.push(ui::body(k, "Signed in with a saved session.")),
    }
    identity.push(ui::kv(k, "Server", session.server.clone()));
    identity.push(ui::kv(k, "Server version", session.state.version.clone()));
    let signing_out = session.sign_out.in_flight;
    identity.push(ui::actions(vec![ui::button(
        k,
        if signing_out {
            "Signing out\u{2026}"
        } else {
            "Sign out"
        },
        ButtonVariant::Neutral,
        !signing_out,
        |s| s.ui.settings.confirm = Some(Confirm::SignOut),
    )]));
    let role = session
        .state
        .user
        .as_ref()
        .map(|u| u.role.clone())
        .filter(|r| !r.is_empty());
    let aside = role
        .map(|role| vec![ui::chip(k, Tone::Muted, role)])
        .unwrap_or_default();
    vec![
        ui::card(k, "You", "", aside, identity),
        workspace(app, k),
    ]
}

fn workspace(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let busy = data.is_busy("workspace");
    let mut body = Vec::new();
    match data.notes.get("workspace") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    if busy {
        body.push(ui::small(k, "Working\u{2026}"));
    }
    body.push(ui::actions(vec![ui::button(
    body.push(ui::actions(vec![ui::button_tx(
        k,
        "Export workspace",
        ButtonVariant::Neutral,
        !busy,
        export,
    )]));
    body.push(ui::divider(k));
    body.push(ui::choices(
        k,
        "import-mode",
        "When the file holds something you already have",
        &IMPORT_MODES.map(|(_, label)| label),
        Some(app.ui.settings.account.import_mode),
        |s: &mut App, i, _| s.ui.settings.account.import_mode = i,
    ));
    body.push(ui::actions(vec![ui::button_tx(
        k,
        "Import workspace",
        ButtonVariant::Neutral,
        !busy,
        |s, tx| {
            let mode = IMPORT_MODES[s.ui.settings.account.import_mode.min(2)].0;
            if mode == "overwrite" {
                s.ui.settings.confirm = Some(Confirm::ImportOverwrite);
            } else {
                pick_import(s, tx, mode);
            }
        },
    )]));
    ui::card(
        k,
        "Your workspace",
        "Move your bots, skills and settings between servers as one file. Passwords and keys are not in it.",
        vec![],
        body,
    )
}

fn export(app: &mut App, tx: &mut Tx) {
    let _ = app;
    let options = FileDialogOptions {
        title: "Export workspace".into(),
        file_name: Some("serabot-workspace.zip".into()),
        ..Default::default()
    }
    .filter("Workspace bundle", &["zip"]);
    tx.save_file(options, |s: &mut App, result, _| match result {
        Ok(Some(path)) => write_export(s, path),
        Ok(None) => {}
        Err(error) => s
            .ui
            .settings
            .remote
            .lock()
            .fail("workspace", format!("Could not open the save dialog. {error}")),
    });
}

fn write_export(app: &mut App, path: PathBuf) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "workspace",
        "Could not export the workspace.",
        move |api, _| {
            let (_, bytes) = api.workspace_bundle_export().map_err(|e| e.to_string())?;
            std::fs::write(&path, bytes)
                .map_err(|e| format!("The file could not be written: {e}."))?;
            Ok(path.display().to_string())
        },
        |data, path| data.ok("workspace", format!("Exported your workspace to {path}.")),
    );
}

pub fn pick_import(app: &mut App, tx: &mut Tx, mode: &'static str) {
    let _ = app;
    let options = FileDialogOptions {
        title: "Import workspace".into(),
        ..Default::default()
    }
    .filter("Workspace bundle", &["zip"]);
    tx.open_file(options, move |s: &mut App, result, _| match result {
        Ok(Some(path)) => import(s, path, mode),
        Ok(None) => {}
        Err(error) => s
            .ui
            .settings
            .remote
            .lock()
            .fail("workspace", format!("Could not open the file dialog. {error}")),
    });
}

fn import(app: &mut App, path: PathBuf, mode: &'static str) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "workspace",
        "Could not import the workspace.",
        move |api, _| {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("The file could not be read: {e}."))?;
            api.workspace_import(mode, &bytes)
                .map_err(|e| e.to_string())
        },
        |data, report| {
            let count = |key: &str| match &report[key] {
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Array(a) => a.len().to_string(),
                _ => "0".into(),
            };
            let notice = format!(
                "Workspace imported: {} added, {} skipped.",
                count("imported"),
                count("skipped")
            );
            data.ok("workspace", notice);
        },
    );
}

fn fill_audio(app: &mut App) {
    app.ui.settings.account.audio_transcription =
        TextEdit::new(app.session.audio.transcription_model.clone());
    app.ui.settings.account.audio_understanding =
        TextEdit::new(app.session.audio.understanding_model.clone());
}

fn save_audio(app: &mut App) {
    app.session.audio.transcription_model =
        app.ui.settings.account.audio_transcription.text.clone();
    app.session.audio.understanding_model =
        app.ui.settings.account.audio_understanding.text.clone();
    watch(app);
    app.session.save_audio();
}

pub fn admin(app: &App, k: &Kit) -> Vec<El> {
    let session = &app.session;
    let state = &session.state;
    let mut blocks = Vec::new();
    if let Some(error) = &session.admin_error {
        blocks.push(ui::error(k, error));
    }
    if let Some(done) = &session.admin_notice {
        blocks.push(ui::notice(k, done));
    }
    blocks.push(ui::card(
        k,
        "People",
        "Invitations, circle members and shared provider access.",
        vec![],
        vec![ui::actions(vec![ui::neutral(
            k,
            "Manage members & invites",
            |s| open(s, SettingsSection::Members),
        )])],
    ));

    let mut checks = Vec::new();
    if let Some(error) = &session.status.error {
        checks.push(ui::error(
            k,
            &format!("Could not load the safety checks. {error} Press Refresh."),
        ));
    }
    match &session.status.status {
        None if session.status.error.is_none() => checks.push(ui::skeleton(k)),
        None => {}
        Some(status) => {
            let count = |n: Option<i64>| match n {
                Some(n) if n >= 0 => n.to_string(),
                _ => "Unknown".into(),
            };
            if let Some(version) = &status.policy_version {
                checks.push(ui::kv(k, "Policy version", version.clone()));
            }
            checks.push(ui::kv(k, "Tasks waiting", count(status.pending_tasks)));
            checks.push(ui::kv(k, "Waiting for OK", count(status.pending_approvals)));
            if !status.approvals.is_empty() {
                let tools: Vec<&str> = status.approvals.iter().map(|a| a.tool.as_str()).collect();
                checks.push(ui::kv(k, "Waiting tools", tools.join(", ")));
            }
        }
    }
    checks.push(ui::kv(
        k,
        "Restart",
        if session.restart_pending {
            "Restart needed to apply changes"
        } else {
            "Up to date"
        },
    ));
    let mut gated: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for bot in &state.listed_bots {
        for tool in &bot.require_approval {
            gated
                .entry(tool.as_str())
                .or_default()
                .push(session.bot_display_name(&bot.id));
        }
    }
    if !gated.is_empty() {
        checks.push(ui::strong(k, "Bots ask you first before using"));
        checks.push(
            row().w_full().flex_wrap().gap(8.0).children(
                gated
                    .into_iter()
                    .map(|(tool, bots)| {
                        ui::chip(k, Tone::Muted, format!("{tool} \u{b7} {}", bots.join(", ")))
                    })
                    .collect::<Vec<_>>(),
            ),
        );
    }
    if !state.providers.is_empty() {
        let egress: Vec<String> = state
            .providers
            .iter()
            .map(|p| {
                format!(
                    "{}: {}",
                    p.id,
                    if p.data_egress_approved {
                        "allowed"
                    } else {
                        "not allowed"
                    }
                )
            })
            .collect();
        checks.push(ui::kv(k, "Data leaving to providers", egress.join(", ")));
    }
    let refresh = ui::ghost(k, "Refresh", |s| {
        watch(s);
        s.session.refresh_status();
    })
    .key("status-refresh");
    blocks.push(ui::card(k, "Safety checks", "", vec![refresh], checks));
    blocks.push(audio_card(app, k));
    blocks
}

fn audio_card(app: &App, k: &Kit) -> El {
    let session = &app.session;
    let state = &session.state;
    let forms = &app.ui.settings.account;
    let feature = |label: &str, on: Option<bool>| match on {
        Some(true) => ui::chip(k, Tone::Ok, format!("{label} on")),
        Some(false) => ui::chip(k, Tone::Muted, format!("{label} off")),
        None => ui::chip(k, Tone::Muted, format!("{label} unknown")),
    };
    let mut body = vec![ui::actions(vec![
        feature("Audio", state.audio_enabled),
        feature("Firecrawl", state.firecrawl_enabled),
        feature("Telegram", state.telegram_enabled),
        feature("Model catalog", state.catalog_fetch),
    ])];
    if state.audio_enabled.is_none() {
        body.push(ui::small(k, "Server settings are still loading."));
    } else {
        body.push(ui::once("audio-fill".into(), |s, _| fill_audio(s)));
        body.push(ui::field(
            k,
            "Transcription model",
            &forms.audio_transcription,
            "Model name",
            |s| &mut s.ui.settings.account.audio_transcription,
        ));
        body.push(ui::field(
            k,
            "Audio understanding model",
            &forms.audio_understanding,
            "Model name",
            |s| &mut s.ui.settings.account.audio_understanding,
        ));
        body.push(ui::toggle(
            k,
            "audio-enabled",
            "Audio understanding",
            "Let bots listen to voice notes and audio files.",
            session.audio.enabled,
            |s| s.session.audio.enabled = !s.session.audio.enabled,
        ));
        body.push(ui::actions(vec![ui::button(
        body.push(ui::actions(vec![ui::button(
            k,
            "Save audio settings",
            ButtonVariant::Submit,
            session.can_admin(),
            save_audio,
        )]));
    }
    ui::card(k, "Server capabilities and audio", "", vec![], body)
}

pub fn about(app: &App, k: &Kit) -> Vec<El> {
    let session = &app.session;
    let update = &session.update;
    let version = ui::card(
        k,
        "SeraBot Desktop",
        "",
        vec![],
        vec![
            ui::kv(k, "App version", env!("CARGO_PKG_VERSION")),
            ui::kv(k, "Server", session.server.clone()),
            ui::kv(k, "Server version", session.state.version.clone()),
        ],
    );
    let mut body = col().w_full().gap(8.0);
    if let Some(notice) = &update.notice {
        body = body.child(ui::notice(k, notice));
    }
    if let Some(info) = &update.info {
        body = body.child(ui::strong(k, format!("v{} available", info.version)));
    }
    if let Some(error) = &update.error {
        body = body.child(ui::error(k, error));
    }
    let mut buttons = vec![ui::button(
        k,
        if update.checking {
            "Checking\u{2026}"
        } else {
            "Check for updates"
        },
        ButtonVariant::Neutral,
        !update.checking,
        |s| {
            watch(s);
            s.session.check_updates_manual();
        },
    )];
    if update.info.is_some() {
        buttons.push(ui::button_tx(
            k,
            "Install and restart",
            ButtonVariant::Submit,
            true,
            |s, tx| {
                let Some(info) = s.session.update.info.clone() else {
                    return;
                };
                match s.session.apply_update(&info) {
                    Ok(()) => tx.quit(),
                    Err(error) => s.session.update.error = Some(error),
                }
            },
        ));
    }
    body = body.child(ui::actions(buttons));
    vec![version, ui::card(k, "Updates", "", vec![], vec![body])]
}
