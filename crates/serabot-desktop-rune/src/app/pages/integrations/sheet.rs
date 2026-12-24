//! The detail dialog of one connector: sign-in, key, test and disconnect.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{ButtonVariant, Kit, TextInput};
use serabot_desktop::ConnectorStatus;
use serabot_desktop::connector_card::{self as cards, CardState};
use serabot_desktop::integrations::{
    COMPOSIO_ID, WHATSAPP_PERSONAL_ID, connector_blurb, connector_title,
};
use serabot_desktop::theme::Tone;

use super::parts::{self, chip, note, styled};
use super::{Confirm, mail, phone};
use crate::app::{App, widgets};

const REMOVABLE: [&str; 4] = ["tavily", "firecrawl", "agentmail", "notion"];

/// The sheet for `id`: a title and what it holds.
pub fn view(s: &App, k: &Kit, id: &str, layer: &mut Vec<El>) {
    let mut over = Vec::new();
    let (title, mut content, footer) = if id == WHATSAPP_PERSONAL_ID {
        (
            "WhatsApp Linked Device".to_owned(),
            vec![phone::whatsapp(s, k)],
            None,
        )
    } else if id == "mail" {
        let (content, footer) = mail::view(s, k, &mut over);
        ("Mail (SMTP / IMAP)".to_owned(), content, footer)
    } else {
        (connector_title(id), connector(s, k, id), None)
    };
    if id != WHATSAPP_PERSONAL_ID && id != "mail" {
        content.push(parts::actions(vec![parts::ghost(
            k,
            "sheet-refresh",
            "Refresh",
            |a, _| a.session.refresh_connectors(),
        )]));
    }
    parts::dialog(k, layer, "connector-sheet", &title, content, footer, close);
    layer.append(&mut over);
}

/// Closing drops typed values and goes back to the saved settings.
pub fn close(app: &mut App) {
    if let Some(id) = app.session.integration_open.clone() {
        app.session.connector_drafts.remove(&id);
    }
    app.ui.integrations.clear_secrets();
    app.session.close_connector_sheet();
}

fn connector(s: &App, k: &Kit, id: &str) -> Vec<El> {
    let Some(found) = s.session.state.connectors.iter().find(|c| c.id == id) else {
        return vec![note(k, "This connector is no longer listed.")];
    };
    if id == COMPOSIO_ID {
        return super::composio::composio(s, k, found);
    }
    let mut out = Vec::new();
    if cards::GOOGLE_IDS.contains(&id)
        && cards::google_setup_offered(&s.session.state.connectors, s.session.is_admin())
    {
        out.push(google_setup(s, k));
    }
    if id == "github" {
        out.push(super::accounts::github(s, k));
        out.push(note(k, "Or connect with a personal access token."));
    }
    if id == "whatsapp" {
        out.push(note(
            k,
            "For a personal number, use the WhatsApp card instead. Business sends always ask you first.",
        ));
    }
    if found.personal.is_some() {
        out.extend(personal(s, k, found));
    } else {
        out.extend(legacy(s, k, found));
    }
    out
}

fn heading(k: &Kit, id: &str, tone: Tone, state: &str) -> El {
    let mut line = row().w_full().items_center().gap(8.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .child(note(k, connector_blurb(id))),
    );
    line = line.child(chip(k, tone, state));
    line
}

fn personal(s: &App, k: &Kit, c: &ConnectorStatus) -> Vec<El> {
    let st = &s.ui.integrations;
    let id = c.id.clone();
    let flow = &s.session.panel.connectors;
    let busy = flow.busy_with(&id);
    let error = flow.errors.get(&id).map(String::as_str);
    let state = cards::connector_card_state(c, error).unwrap_or(CardState::NotSetUp {
        hint: cards::DEFAULT_ADMIN_HINT.to_owned(),
    });
    let mut out = vec![heading(k, &id, state.tone(), state.pill())];
    match &state {
        CardState::NotSetUp { hint } => {
            out.push(parts::body(k, &format!("Not set up yet. {hint}")))
        }
        CardState::Connect { oauth, token } => {
            if *token {
                let help = cards::token_help(&id);
                let label = help.as_ref().map_or("Access token", |h| h.label);
                let send = id.clone();
                out.push(parts::secret(
                    k,
                    "token",
                    label,
                    &st.token,
                    "Paste it here",
                    st.revealed.contains("token"),
                    |a| &mut a.ui.integrations.token,
                    |a| a.ui.integrations.toggle("token"),
                    move |a, _| connect_token(a, &send),
                ));
                if id == "whatsapp" {
                    out.push(parts::input(
                        k,
                        "phone-id",
                        "Phone Number ID",
                        &st.phone_id,
                        "",
                        |a| &mut a.ui.integrations.phone_id,
                    ));
                    out.push(parts::input(
                        k,
                        "business-id",
                        "WhatsApp Business Account ID (optional, for templates)",
                        &st.business_id,
                        "",
                        |a| &mut a.ui.integrations.business_id,
                    ));
                }
                if let Some(local) = &st.token_error {
                    out.push(parts::error(k, local));
                }
                let send = id.clone();
                let mut buttons = vec![styled(
                    k,
                    "connect-token",
                    if busy { "Connecting…" } else { "Connect" },
                    ButtonVariant::Submit,
                    busy,
                    move |a, _| connect_token(a, &send),
                )];
                if let Some(help) = help {
                    let url = help.url;
                    buttons.push(parts::ghost(
                        k,
                        "token-help",
                        "How to get one",
                        move |a, _| {
                            a.session.open_in_browser(url.to_owned());
                        },
                    ));
                }
                if *oauth {
                    let send = id.clone();
                    buttons.push(styled(
                        k,
                        "oauth",
                        "Sign in instead",
                        ButtonVariant::Neutral,
                        busy,
                        move |a, _| a.session.panel.connect_connector(&send),
                    ));
                }
                out.push(parts::actions(buttons));
            } else if *oauth {
                let send = id.clone();
                out.push(parts::actions(vec![styled(
                    k,
                    "oauth",
                    if busy { "Connecting…" } else { "Connect" },
                    ButtonVariant::Submit,
                    busy,
                    move |a, _| a.session.panel.connect_connector(&send),
                )]));
            }
            if flow.waiting.as_deref() == Some(id.as_str()) {
                out.push(parts::warning(
                    k,
                    "Finish signing in in your browser, then check status.",
                ));
                out.push(parts::actions(vec![parts::button(
                    k,
                    "check-status",
                    "Check status",
                    |a, _| a.session.refresh_connectors(),
                )]));
            }
        }
        CardState::Connected { account } => {
            if let Some(line) = state.connected_line() {
                out.push(parts::body(k, &line));
            }
            if account.is_none() && id == "notion" {
                out.push(note(k, cards::NOTION_SHARE_HINT));
            }
            let testing = s.session.connector_testing.as_deref() == Some(id.as_str());
            let ask = Confirm::Disconnect(id.clone());
            let test = id.clone();
            let mut buttons = vec![
                styled(
                    k,
                    "test",
                    if testing { "Testing…" } else { "Test" },
                    ButtonVariant::Neutral,
                    testing,
                    move |a, _| a.session.test_connector(test.clone()),
                ),
                styled(
                    k,
                    "disconnect",
                    "Disconnect",
                    ButtonVariant::Danger,
                    busy,
                    move |a, _| a.ui.integrations.confirm = Some(ask.clone()),
                ),
            ];
            if s.session.is_admin() && REMOVABLE.contains(&id.as_str()) {
                let ask = Confirm::RemoveSecrets(id.clone());
                buttons.push(parts::ghost(
                    k,
                    "remove-key",
                    "Remove saved key",
                    move |a, _| {
                        a.ui.integrations.confirm = Some(ask.clone());
                    },
                ));
            }
            out.push(parts::actions(buttons));
            out.extend(test_result(s, k, &id));
        }
        CardState::Error { message } => {
            out.push(parts::error(k, message));
            let send = id.clone();
            out.push(parts::actions(vec![
                parts::button(k, "try-again", "Try again", move |a, _| {
                    a.session.panel.clear_connector_error(&send);
                }),
                parts::ghost(k, "error-refresh", "Refresh", |a, _| {
                    a.session.refresh_connectors();
                }),
            ]));
        }
    }
    if s.session.is_admin()
        && let Some(redirect) = c.personal.as_ref().and_then(|p| p.redirect_uri.clone())
    {
        out.push(redirect_line(k, &redirect));
    }
    out
}

fn connect_token(app: &mut App, id: &str) {
    let st = &mut app.ui.integrations;
    st.token_error = None;
    let token = st.token.text.clone();
    let token = if id == "whatsapp" {
        match cards::pack_whatsapp_token(&token, &st.phone_id.text, &st.business_id.text) {
            Ok(packed) => packed,
            Err(message) => {
                st.token_error = Some(message.to_string());
                return;
            }
        }
    } else {
        token
    };
    parts::wipe(&mut st.token);
    st.phone_id = TextEdit::new("");
    st.business_id = TextEdit::new("");
    let mut token = zeroize::Zeroizing::new(token);
    app.session.panel.connect_connector_token(id, &token);
    zeroize::Zeroize::zeroize(&mut *token);
}

fn redirect_line(k: &Kit, redirect: &str) -> El {
    let copy = redirect.to_owned();
    col()
        .w_full()
        .gap(4.0)
        .child(note(k, "Redirect address to register with the provider"))
        .child(
            text(redirect.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap(),
        )
        .child(parts::actions(vec![parts::ghost(
            k,
            "copy-redirect",
            "Copy",
            move |_, tx: &mut Tx| tx.copy(copy.clone()),
        )]))
}

fn test_result(s: &App, k: &Kit, id: &str) -> Vec<El> {
    s.session
        .state
        .connector_tests
        .get(id)
        .map(|result| {
            if result.ok {
                note(k, &result.message)
            } else {
                parts::error(k, &result.message)
            }
        })
        .into_iter()
        .collect()
}

/// The sign-in pages an admin may open for providers without a built-in flow.
const AUTH_URLS: [(&str, &str); 8] = [
    (
        "google_drive",
        "https://accounts.google.com/o/oauth2/v2/auth",
    ),
    (
        "google_sheets",
        "https://accounts.google.com/o/oauth2/v2/auth",
    ),
    (
        "google_calendar",
        "https://accounts.google.com/o/oauth2/v2/auth",
    ),
    ("gmail", "https://accounts.google.com/o/oauth2/v2/auth"),
    (
        "outlook",
        "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    ),
    (
        "outlook_calendar",
        "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    ),
    ("notion", "https://api.notion.com/v1/oauth/authorize"),
    ("agentmail", "https://app.agentmail.to/"),
];

/// HTTPS only. A redirect address is added only when it is plain enough that
/// it cannot smuggle further parameters in.
pub fn auth_url(id: &str, redirect: Option<&str>) -> Option<String> {
    let base = AUTH_URLS.iter().find(|(key, _)| *key == id)?.1;
    let safe = redirect.filter(|value| {
        value.starts_with("http")
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._~:/?@#%".contains(c))
    });
    Some(match safe {
        Some(redirect) => format!("{base}?redirect_uri={redirect}"),
        None => base.to_owned(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    OneDrive,
    SignIn,
    Authorize(String),
    Key { replace: bool },
}

pub fn action(c: &ConnectorStatus) -> Option<Action> {
    if c.id == "onedrive" {
        return Some(Action::OneDrive);
    }
    if cards::supports_sign_in(c) {
        return Some(Action::SignIn);
    }
    if !c.secrets.contains_key("api_key")
        && let Some(url) = auth_url(&c.id, c.redirect_uri.as_deref())
    {
        return Some(Action::Authorize(url));
    }
    let roles = cards::editable_roles(c);
    (!roles.is_empty()).then(|| Action::Key {
        replace: roles
            .iter()
            .any(|role| c.secrets.get(role).is_some_and(|secret| secret.configured)),
    })
}

fn secret_label(role: &str) -> String {
    if role == "api_key" {
        return "API key".to_owned();
    }
    let mut words = role.replace('_', " ");
    if let Some(first) = words.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    words
}

fn legacy(s: &App, k: &Kit, c: &ConnectorStatus) -> Vec<El> {
    let st = &s.ui.integrations;
    let id = c.id.clone();
    let title = connector_title(&id);
    let admin = s.session.is_admin();
    let connected = cards::legacy_connected(c);
    let signed_in = cards::supports_sign_in(c) && connected;
    let result = s.session.state.connector_tests.get(&id);
    let attention = result.is_some_and(|r| !r.ok);
    let testing = s.session.connector_testing.as_deref() == Some(id.as_str());
    let state = if attention {
        "Needs attention"
    } else if connected {
        "Connected"
    } else {
        "Not connected"
    };
    let mut out = vec![heading(
        k,
        &id,
        cards::legacy_tone(connected, attention),
        state,
    )];
    if signed_in {
        out.push(parts::body(
            k,
            &format!("Signed in with your {title} account."),
        ));
    }
    if id == "onedrive" {
        out.push(note(
            k,
            if connected {
                "Connected to your Microsoft OneDrive account. Bots can browse your full drive (list, search, recent, info, read) and upload with your approval."
            } else {
                "Once connected, bots can browse your full Microsoft OneDrive (list, search, recent, info, read) and upload with your approval."
            },
        ));
    }
    let what = action(c);
    let elevenlabs_sign_in = id == "elevenlabs" && what == Some(Action::SignIn);
    let can_act = admin || elevenlabs_sign_in;
    let mut buttons = Vec::new();
    let test_id = id.clone();
    let test = styled(
        k,
        "test",
        if testing { "Testing…" } else { "Test" },
        ButtonVariant::Neutral,
        testing,
        move |a, _| a.session.test_connector(test_id.clone()),
    );
    match what.clone() {
        Some(Action::OneDrive) => {
            let od = &s.session.panel.onedrive;
            buttons.push(styled(
                k,
                "onedrive-connect",
                if connected {
                    "Reconnect"
                } else {
                    "Connect OneDrive"
                },
                if connected {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Submit
                },
                od.busy,
                |a, _| a.session.panel.connect_onedrive(),
            ));
            if connected {
                buttons.push(styled(
                    k,
                    "onedrive-disconnect",
                    "Disconnect",
                    ButtonVariant::Danger,
                    od.busy,
                    |a, _| a.ui.integrations.confirm = Some(Confirm::OneDrive),
                ));
                buttons.push(test);
            }
            if od.waiting {
                out.push(parts::warning(
                    k,
                    "Finish signing in with Microsoft in your browser, then check status.",
                ));
                buttons.push(parts::button(k, "check-status", "Check status", |a, _| {
                    a.session.refresh_connectors();
                }));
            }
            if let Some(error) = &od.error {
                out.push(parts::error(k, error));
            }
        }
        Some(Action::SignIn) if can_act => {
            let allowed = s.session.can_admin() || elevenlabs_sign_in;
            let signing = s.session.oauth_signing_in.as_deref() == Some(id.as_str());
            let callback = c
                .oauth
                .as_ref()
                .and_then(|o| o.callback_uri.clone())
                .unwrap_or_default();
            let send = id.clone();
            let label = if signing {
                "Signing in…".to_owned()
            } else if signed_in {
                "Reconnect".to_owned()
            } else {
                format!("Sign in with {title}")
            };
            buttons.push(styled(
                k,
                "sign-in",
                &label,
                if connected {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Submit
                },
                signing || !allowed,
                move |a, _| a.session.sign_in_connector(send.clone(), callback.clone()),
            ));
            if signed_in {
                let ask = Confirm::SignOut(id.clone());
                buttons.push(styled(
                    k,
                    "sign-out",
                    "Sign out",
                    ButtonVariant::Danger,
                    !allowed,
                    move |a, _| a.ui.integrations.confirm = Some(ask.clone()),
                ));
                buttons.push(test);
            }
        }
        Some(Action::Authorize(url)) if can_act => {
            buttons.push(styled(
                k,
                "authorize",
                if connected { "Reconnect" } else { "Connect" },
                ButtonVariant::Submit,
                false,
                move |a, _| a.session.open_in_browser(url.clone()),
            ));
            buttons.push(test);
        }
        Some(Action::Key { replace }) if admin => {
            for role in cards::editable_roles(c) {
                let slot = format!("{id}/{role}");
                let edit = st.keys.get(&slot).unwrap_or(&st.blank);
                let shown = st.revealed.contains(slot.as_str());
                let lens = slot.clone();
                let toggle = slot.clone();
                let send = id.clone();
                let input = TextInput::new(edit)
                    .label(secret_label(&role))
                    .placeholder("Paste it here")
                    .width(None)
                    .secure()
                    .revealed(shown)
                    .on_edit(move |a: &mut App| {
                        a.ui.integrations.keys.entry(lens.clone()).or_default()
                    })
                    .on_submit(move |a: &mut App, _: &mut Tx| add_key(a, &send))
                    .build(k);
                let line = row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(
                        col()
                            .key(format!("key-{role}"))
                            .grow(1.0)
                            .min_w(0.0)
                            .child(input),
                    )
                    .child(parts::ghost(
                        k,
                        &format!("reveal-{role}"),
                        if shown { "Hide" } else { "Show" },
                        move |a, _| a.ui.integrations.toggle(&toggle),
                    ));
                out.push(parts::labelled(k, &secret_label(&role), line));
            }
            let has_values = st.keys.iter().any(|(slot, edit)| {
                slot.starts_with(&format!("{id}/")) && !edit.text.trim().is_empty()
            });
            let send = id.clone();
            buttons.push(styled(
                k,
                "add-key",
                if replace { "Replace key" } else { "Add key" },
                ButtonVariant::Submit,
                !has_values,
                move |a, _| add_key(a, &send),
            ));
            if let Some(help) = cards::token_help(&id) {
                let url = help.url;
                buttons.push(parts::ghost(k, "get-key", "Get a key", move |a, _| {
                    a.session.open_in_browser(url.to_owned());
                }));
            }
            if connected {
                buttons.push(test);
            }
        }
        _ => {}
    }
    if !can_act && what.as_ref().is_some_and(|a| *a != Action::OneDrive) && !connected {
        out.push(note(k, "Your admin sets this one up."));
    }
    out.push(parts::actions(buttons));
    out.extend(test_result(s, k, &id));
    if admin {
        out.extend(advanced(s, k, c));
    }
    out
}

/// Saves the typed key roles and wipes the fields.
fn add_key(app: &mut App, id: &str) {
    if !app.session.can_admin() {
        return;
    }
    let prefix = format!("{id}/");
    let mut any = false;
    for (slot, edit) in &mut app.ui.integrations.keys {
        if let Some(role) = slot.strip_prefix(&prefix)
            && !edit.text.trim().is_empty()
        {
            app.session.set_connector_value(id, role, edit.text.clone());
            parts::wipe(edit);
            any = true;
        }
    }
    if any {
        app.session.add_connector_key(id.to_owned());
    }
}

fn advanced(s: &App, k: &Kit, c: &ConnectorStatus) -> Vec<El> {
    let st = &s.ui.integrations;
    let id = c.id.clone();
    let open = st.advanced;
    let mut out = vec![parts::actions(vec![parts::ghost(
        k,
        "advanced",
        if open { "Hide advanced" } else { "Advanced" },
        |a, _| a.ui.integrations.advanced = !a.ui.integrations.advanced,
    )])];
    if !open {
        return out;
    }
    let draft = s.session.connector_drafts.get(&id);
    let enabled = draft.map_or(c.enabled, |d| d.enabled);
    let dirty = draft
        .is_some_and(|d| d.enabled != c.enabled || d.values.values().any(|v| !v.trim().is_empty()));
    out.push(note(
        k,
        &format!(
            "Kind: {}. {}.{}",
            c.kind,
            if enabled { "Turned on" } else { "Turned off" },
            if dirty { " Unsaved changes." } else { "" }
        ),
    ));
    if let Some(oauth) = &c.oauth {
        out.push(note(k, &format!("Client id: {}", oauth.client_id)));
        if let Some(redirect) = &oauth.callback_uri {
            out.push(redirect_line(k, redirect));
        }
    }
    let roles: Vec<String> = c
        .secrets
        .iter()
        .filter_map(|(role, secret)| Some(format!("{role}: {}", secret.name.as_deref()?)))
        .collect();
    if !roles.is_empty() {
        out.push(note(k, &format!("Saved secrets: {}", roles.join(", "))));
    }
    if id != "onedrive" {
        out.push(note(
            k,
            "Turning a connector on makes it available. Give its tools to a bot in Bots. Reading and sending still ask you first.",
        ));
        let (toggle, save, discard, test) = (id.clone(), id.clone(), id.clone(), id.clone());
        out.push(parts::actions(vec![
            parts::button(
                k,
                "toggle",
                if enabled { "Turn off" } else { "Turn on" },
                move |a, _| a.session.toggle_connector(&toggle),
            ),
            styled(
                k,
                "save-settings",
                "Save settings",
                ButtonVariant::Neutral,
                !dirty,
                move |a, _| a.session.save_connector(save.clone()),
            ),
            styled(
                k,
                "discard",
                "Discard",
                ButtonVariant::Ghost,
                !dirty,
                move |a, _| {
                    a.session.connector_drafts.remove(&discard);
                },
            ),
            parts::ghost(k, "test-advanced", "Test", move |a, _| {
                a.session.test_connector(test.clone());
            }),
        ]));
    }
    out
}

fn google_setup(s: &App, k: &Kit) -> El {
    let st = &s.ui.integrations;
    let flow = &s.session.panel.connectors;
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Set up Google"))
        .child(note(
            k,
            "One Google app for everyone. Each person then connects their own account.",
        ));
    for (i, step) in cards::GOOGLE_SETUP_STEPS.iter().enumerate() {
        body = body.child(note(k, &format!("{}. {step}", i + 1)));
    }
    if let Some(redirect) = cards::google_redirect_uri(&s.session.state.connectors) {
        body = body.child(redirect_line(k, &redirect));
    }
    body = body
        .child(parts::input(
            k,
            "google-id",
            "Client ID",
            &st.google_id,
            "",
            |a| &mut a.ui.integrations.google_id,
        ))
        .child(parts::secret(
            k,
            "google-secret",
            "Client secret",
            &st.google_secret,
            "",
            st.revealed.contains("google-secret"),
            |a| &mut a.ui.integrations.google_secret,
            |a| a.ui.integrations.toggle("google-secret"),
            |a, _| save_google(a),
        ));
    if let Some(error) = &flow.google_error {
        body = body.child(parts::error(k, error));
    }
    if flow.google_saved {
        body = body.child(note(k, "Saved. People can connect Google now."));
    }
    body.child(parts::actions(vec![
        styled(
            k,
            "google-save",
            if flow.google_busy {
                "Saving…"
            } else {
                "Save"
            },
            ButtonVariant::Neutral,
            flow.google_busy,
            |a, _| save_google(a),
        ),
        parts::ghost(k, "google-console", "Open Google Cloud Console", |a, _| {
            a.session
                .open_in_browser(cards::GOOGLE_CONSOLE_URL.to_owned());
        }),
    ]))
}

fn save_google(app: &mut App) {
    let st = &mut app.ui.integrations;
    let (id, secret) = (st.google_id.text.clone(), st.google_secret.text.clone());
    if id.trim().is_empty() || secret.trim().is_empty() {
        return;
    }
    let secret = zeroize::Zeroizing::new(secret);
    app.session.panel.save_google_setup(&id, &secret);
    st.google_id = TextEdit::new("");
    parts::wipe(&mut st.google_secret);
}
