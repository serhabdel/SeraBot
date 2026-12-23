//! Synthetic browsers for snapshots and tests.

use serabot_desktop::session::Section;
use serabot_desktop::{
    BrowserController, BrowserDialog, BrowserFileChooser, BrowserProfile, BrowserSessionInfo,
    BrowserTab, BrowserViewport, SigninBlocked,
};

use crate::app::{App, Scene, shell};

/// A drawn placeholder page, not a real site.
const PAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAUAAAADICAIAAAAWZq/8AAACOklEQVR42u3cMQ3FIBiFUeRUABIIKqoBTchBDAMSOnVvugDh3BwF5H3b/xpiuoFNBU8AAgYEDAgYBAwIGBAwIGAQMCBgQMAgYEDAgIABAYOAAQEDAgYEDAIGBAwIGAQMCBgQMCBgEDCwYMBjdGBTAgYBAwIGBAwCBgQMCBgQMAgYEDAgYBAwIGBAwICAQcCAgAEBAwIGAQMCBgQMAgYEDAgYEDAIGBAwIGBAwCBgQMDA3ICz2TtpCdgEjIBNwAIWsAlYwCZgBGwCRsAmYAEL2AQsYBMwAjYBC1jAJmABm4ARsAkYAZuABSxgE7D/AwMCBgF7BRAwIGBAwCBgQMCAgAEBg4ABAQMCBgEDAgYEDAgYBPxZNTt1AjYTsIDNBCxgMwGbCVjAZgIWsJmABWwmYDMBu8QCl1heAQQMCBgQMAgYEDAgYEDAIGBAwIBbaLO1L5YFbCZgAZuABSxgE7CAzQQsYDMBC9gELGAzAQvYTMAuscAlFiBgQMCAgEHAgIABAYOAAQEDAgYEDAIGBAwIGBAwCBgQMCBgEPBPV2kn82NCwAIGAQsYAQtYwAhYwCBgAYOABYyABSxgBCxgELCAEbCABYyABQwCFjAIWMAIWMACRsACBgELGAQsYAQsYAEjYAGDgAWMgAUsYAQsYPBdaEDAIGBAwICAAQGDgAEBAwIGAQMCBgQMCBgEDAgYEDAIGBAwIGBAwCBgQMCAgAEBg4ABAQMCBgEDAgYEDAgYBAwIGBAwIGAQMDDTA46htCZcThIfAAAAAElFTkSuQmCC";

pub const SCENES: &[Scene] = &[
    ("browser", grid),
    ("browser-empty", |app| {
        grid(app);
        app.session.panel.sessions.clear();
        app.session.panel.shots.clear();
        app.session.panel.profiles.clear();
    }),
    ("browser-loading", |app| {
        shell::signed_in(app, Section::Browser);
        app.session.panel.page_open = true;
    }),
    ("browser-delete-profile", |app| {
        grid(app);
        app.session.panel.browser_error = Some("The browser did not start. Try again.".into());
        app.ui.browser.delete_profile = Some("work".into());
    }),
    ("browser-focus", focus),
    ("browser-control", |app| {
        focus(app);
        app.session.panel.sessions[0].controller = BrowserController::User;
    }),
    ("browser-dialog", |app| {
        focus(app);
        let session = &mut app.session.panel.sessions[0];
        session.controller = BrowserController::User;
        session.dialog = Some(BrowserDialog {
            id: "dialog-1".into(),
            kind: "confirm".into(),
            message: "Send the form now?".into(),
            default_prompt: None,
        });
        session.file_chooser = Some(BrowserFileChooser {
            mode: "selectSingle".into(),
        });
    }),
    ("browser-end", |app| {
        focus(app);
        app.session.panel.sessions[0].signin_blocked = Some(SigninBlocked {
            provider: "portal".into(),
            message: "This site is waiting for you to sign in.".into(),
            kind: Some("needs_you".into()),
        });
        app.ui.browser.confirm_end = true;
    }),
];

fn session(id: &str, name: &str, active: bool) -> BrowserSessionInfo {
    let url = active.then(|| "https://portal.example.invalid/orders".to_owned());
    BrowserSessionInfo {
        id: id.into(),
        profile_name: name.into(),
        active,
        url: url.clone(),
        title: active.then(|| "Orders".into()),
        controller: BrowserController::Bot,
        tabs: url
            .map(|url| {
                vec![
                    BrowserTab {
                        id: "tab-1".into(),
                        url,
                        title: "Orders".into(),
                        active: true,
                    },
                    BrowserTab {
                        id: "tab-2".into(),
                        url: "https://wiki.example.invalid/".into(),
                        title: String::new(),
                        active: false,
                    },
                ]
            })
            .unwrap_or_default(),
        pointer: None,
        bot: active.then(|| "main".into()),
        conversation_id: None,
        signin_blocked: None,
        idle_secs: active.then_some(95),
        last_nav_host: active.then(|| "portal.example.invalid".into()),
        loading: None,
        viewport: Some(BrowserViewport {
            width: 1280,
            height: 800,
            dpr: 1.0,
        }),
        dialog: None,
        file_chooser: None,
        download: None,
        cursor: None,
        updated_at: "2026-12-23T09:00:00Z".into(),
    }
}

fn profile(id: &str, name: &str, is_default: bool, bots: &[&str]) -> BrowserProfile {
    BrowserProfile {
        id: id.into(),
        name: name.into(),
        is_default,
        bots: bots.iter().map(|b| (*b).to_owned()).collect(),
        created_at: None,
        last_used_at: None,
    }
}

fn grid(app: &mut App) {
    shell::signed_in(app, Section::Browser);
    let panel = &mut app.session.panel;
    panel.page_open = true;
    panel.sessions_loaded = true;
    panel.profiles_loaded = true;
    panel.idle_timeout_secs = Some(900);
    panel.sessions = vec![
        session("default", "Default", true),
        session("work", "Work", false),
    ];
    panel.shots.insert("default".into(), PAGE.into());
    panel.profiles = vec![
        profile("default", "Default", true, &["main"]),
        profile("work", "Work", false, &[]),
    ];
}

fn focus(app: &mut App) {
    grid(app);
    app.session.panel.focus = Some("default".into());
}
