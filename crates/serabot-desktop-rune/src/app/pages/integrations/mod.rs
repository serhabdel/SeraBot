//! Integrations: what is connected, what is open to set up, the plugin
//! marketplace, the shipped bots and Composio.

mod accounts;
mod bots;
mod composio;
mod mail;
mod market;
pub mod parts;
mod phone;
pub mod remote;
mod scenes;
mod sheet;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use rune::{Cx, El, TextEdit, Tx, col, row};
use rune_kit::{Kit, SegmentedControl, TextInput};
use serabot_desktop::integrations::{self, COMPOSIO_ID, Entry, Source, Tab};
use serabot_desktop::marketplace::{IntegrityPin, StatusFilter};
use serabot_desktop::theme::Tone;

use self::parts::note;
use crate::app::shell::signed_in;
use crate::app::{App, icons, widgets};

pub use self::scenes::SCENES;

#[derive(Default)]
pub struct State {
    tab: Tab,
    search: TextEdit,
    category: String,
    status: StatusFilter,
    pub confirm: Option<Confirm>,
    revealed: BTreeSet<String>,
    /// Stands in for a keyed field nothing has been typed into yet.
    blank: TextEdit,
    token: TextEdit,
    phone_id: TextEdit,
    business_id: TextEdit,
    token_error: Option<String>,
    google_id: TextEdit,
    google_secret: TextEdit,
    composio_key: TextEdit,
    composio_search: TextEdit,
    keys: BTreeMap<String, TextEdit>,
    advanced: bool,
    account_label: TextEdit,
    config: BTreeMap<String, TextEdit>,
    config_error: Option<String>,
    mcp: market::McpServers,
    mail: mail::Mail,
    whatsapp: phone::WhatsApp,
    social: phone::Social,
    pub inbox: remote::Inbox,
    /// MCP tool-schema integrity pins from the marketplace.
    pub integrity_pins: Option<Vec<IntegrityPin>>,
    /// The pin whose schema diff dialog is open.
    pub integrity_diff: Option<IntegrityPin>,
    pub integrity_loaded: bool,
    pub integrity_busy: bool,
}

impl State {
    fn toggle(&mut self, key: &str) {
        if !self.revealed.remove(key) {
            self.revealed.insert(key.to_owned());
        }
    }

    /// Forgets every typed secret.
    fn clear_secrets(&mut self) {
        for edit in [
            &mut self.token,
            &mut self.google_secret,
            &mut self.composio_key,
        ] {
            parts::wipe(edit);
        }
        for edit in self.keys.values_mut() {
            parts::wipe(edit);
        }
        if let Some(form) = self.mail.form.as_mut() {
            parts::wipe(&mut form.password);
        }
        self.mail.form = None;
        self.revealed.clear();
        self.token_error = None;
        self.advanced = false;
    }
}

/// What the open confirmation would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    Disconnect(String),
    RemoveSecrets(String),
    SignOut(String),
    OneDrive,
    ComposioUnlink(String),
    ComposioRemoveKey,
    Uninstall(String),
    DeleteMcp(String),
    Mail(String),
    WhatsApp,
    RemoveBot(String),
}

pub fn inbox(app: &mut App) -> &mut remote::Inbox {
    &mut app.ui.integrations.inbox
}

pub fn view(s: &App, k: &Kit, _cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let st = &s.ui.integrations;
    let tab = s.session.integrations_tab_request.unwrap_or(st.tab);
    let tabs: Vec<&str> = Tab::ALL.iter().map(|t| t.label()).collect();
    let selected = Tab::ALL.iter().position(|t| *t == tab);
    let picker = SegmentedControl::new(&tabs, selected)
        .key("tabs")
        .label("Integrations view")
        .fit()
        .on_pick(|a: &mut App, i, _| {
            a.session.integrations_tab_request = None;
            a.ui.integrations.tab = Tab::ALL[i];
            a.ui.integrations.search = TextEdit::new("");
            if Tab::ALL[i] == Tab::Bots {
                a.session.open_meet_team();
            }
        })
        .build(k);
    let mut blocks = vec![picker];
    if tab != Tab::Composio {
        let hint = match tab {
            Tab::Bots => "Search bots",
            Tab::Marketplace => "Search plugins",
            _ => "Search integrations",
        };
        let search = TextInput::new(&st.search)
            .label(hint)
            .placeholder(hint)
            .leading_icon(&icons::SEARCH)
            .clear_button()
            .on_action(|a: &mut App, _| a.ui.integrations.search = TextEdit::new(""))
            .width(None)
            .on_edit(|a: &mut App| &mut a.ui.integrations.search)
            .build(k);
        blocks.push(row().key("search").w_full().child(search));
    }
    match tab {
        Tab::Installed => blocks.extend(installed(s, k)),
        Tab::Marketplace => blocks.extend(market::tab(s, k)),
        Tab::Bots => blocks.extend(bots::tab(s, k)),
        Tab::Composio => blocks.extend(composio(s, k)),
    }
    overlays(s, k, layer);
    let refresh = parts::button(k, "refresh", "Refresh", refresh);
    let page = widgets::page_with(
        k,
        "Integrations",
        "Accounts, tools and apps your bots can use.",
        Some(refresh),
        blocks,
    );
    col()
        .key("integrations")
        .w_full()
        .h_full()
        .on_mount(|a: &mut App, tx: &mut Tx| {
            if a.session.credentials.is_some() {
                a.session.load_github();
                mail::load(a, tx);
            }
        })
        .child(page)
}

fn refresh(app: &mut App, tx: &mut Tx) {
    let tab = app
        .session
        .integrations_tab_request
        .unwrap_or(app.ui.integrations.tab);
    match tab {
        Tab::Installed => {
            app.session.refresh_connectors();
            app.session.load_github();
            mail::load(app, tx);
        }
        Tab::Marketplace => {
            app.session.refresh_marketplace();
            market::load_custom(app, tx);
            market::load_integrity(app, tx);
        }
        Tab::Bots => app.session.open_meet_team(),
        Tab::Composio => {
            app.session.refresh_connectors();
            app.session.panel.composio.load("");
        }
    }
}

fn mail_entry(s: &App) -> Entry {
    let status =
        s.ui.integrations
            .mail
            .status
            .as_ref()
            .and_then(|r| r.as_ref().ok());
    let connected = status.is_some_and(|m| m.connected || !m.accounts.is_empty());
    let (meta, pill, tone) = if connected {
        let count = status.map_or(0, |m| m.accounts.len());
        (
            status
                .and_then(|m| m.username.clone())
                .unwrap_or_else(|| "Your mailbox".to_owned()),
            if count > 1 {
                format!("{count} connected")
            } else {
                "Connected".to_owned()
            },
            Tone::Ok,
        )
    } else {
        (
            "Mailbox".to_owned(),
            "Not connected".to_owned(),
            Tone::Muted,
        )
    };
    Entry {
        source: Source::Connector("mail".to_owned()),
        brand_key: "agentmail".to_owned(),
        name: "Mail (SMTP / IMAP)".to_owned(),
        suite_label: "Mail".to_owned(),
        blurb: "Read and send email from any SMTP/IMAP mailbox (Hostinger, custom domain, etc.)."
            .to_owned(),
        pill,
        tone,
        set_up: connected,
        meta,
    }
}

fn entry_row(k: &Kit, entry: &Entry) -> El {
    let source = entry.source.clone();
    let key = match &entry.source {
        Source::Connector(id) => format!("connector-{id}"),
        Source::Plugin(slug) => format!("plugin-{slug}"),
    };
    parts::open_row(
        k,
        &key,
        &entry.name,
        &entry.blurb,
        Some((entry.tone, &entry.pill)),
        move |a| match &source {
            Source::Connector(id) => a.session.open_connector_sheet(id.clone()),
            Source::Plugin(slug) => a.session.open_plugin(slug.clone()),
        },
    )
}

fn section(k: &Kit, title: &str, entries: &[Entry]) -> El {
    col()
        .key(format!("section-{title}"))
        .w_full()
        .gap(2.0)
        .child(widgets::section_title(k, title))
        .children(entries.iter().map(|e| entry_row(k, e)))
}

fn installed(s: &App, k: &Kit) -> Vec<El> {
    let state = &s.session.state;
    let needle = s.ui.integrations.search.text.clone();
    let mut out = Vec::new();
    let failure = s
        .session
        .section_load_error
        .clone()
        .or_else(|| state.error.clone());
    if let Some(error) = &failure {
        out.push(widgets::failed(k, error, |a| {
            a.session.retry_section_load();
        }));
    }
    if !state.connectors_loaded {
        if failure.is_some() {
            out.push(note(k, "Could not load integrations."));
        } else {
            use rune_kit::Skeleton;
            for i in 0..4 {
                out.push(
                    col()
                        .key(format!("skeleton-{i}"))
                        .w_full()
                        .child(Skeleton::new().height(44.0).build(k)),
                );
            }
        }
        return out;
    }
    let errors = &s.session.panel.connectors.errors;
    let lookup = |id: &str| errors.get(id).cloned();
    let mut view = integrations::installed(&state.connectors, &state.marketplace, &lookup);
    if let Some(github) = &s.session.mcp_ui.github {
        integrations::apply_github(&mut view, github);
    }
    integrations::add_whatsapp_personal(&mut view);
    let mail = mail_entry(s);
    if mail.set_up {
        view.set_up.push(mail);
    } else if let Some((_, cards)) = view
        .available
        .iter_mut()
        .find(|(suite, _)| *suite == "Notes and email")
    {
        cards.push(mail);
    } else {
        view.available.push(("Notes and email", vec![mail]));
    }
    let keep = |entries: Vec<Entry>| -> Vec<Entry> {
        entries
            .into_iter()
            .filter(|e| integrations::matches(e, &needle))
            .collect()
    };
    let set_up = keep(view.set_up);
    let available: Vec<(&str, Vec<Entry>)> = view
        .available
        .into_iter()
        .map(|(suite, entries)| (suite, keep(entries)))
        .filter(|(_, entries)| !entries.is_empty())
        .collect();
    let lowered = needle.trim().to_lowercase();
    let social = lowered.is_empty()
        || "social linkedin instagram facebook x google youtube telegram"
            .contains(lowered.as_str());
    if set_up.is_empty() && lowered.is_empty() {
        out.push(widgets::empty(
            k,
            &icons::CONNECTORS,
            "Nothing set up yet",
            "Connect an account below, or add a plugin from the marketplace.",
            Some(parts::button(k, "browse", "Browse Marketplace", |a, _| {
                a.ui.integrations.tab = Tab::Marketplace;
            })),
        ));
    } else if !set_up.is_empty() {
        out.push(section(k, "Set up", &set_up));
    }
    let nothing = set_up.is_empty() && available.is_empty();
    for (suite, entries) in &available {
        out.push(section(k, suite, entries));
    }
    if social {
        out.push(phone::telegram(s, k));
        out.push(phone::social(s, k));
        out.push(phone::google_connect(k));
    } else if nothing {
        out.push(widgets::empty(
            k,
            &icons::SEARCH,
            "No integrations match that search",
            "Try a shorter word.",
            None,
        ));
    }
    out
}

fn composio(s: &App, k: &Kit) -> Vec<El> {
    let state = &s.session.state;
    if state.connectors.iter().any(|c| c.id == COMPOSIO_ID) {
        return composio::composio_card(s, k);
    }
    if !state.connectors_loaded {
        return vec![note(k, "Loading Composio…")];
    }
    if let Some(error) = &s.session.section_load_error {
        return vec![widgets::failed(k, error, |a| {
            a.session.retry_section_load();
        })];
    }
    vec![widgets::empty(
        k,
        &icons::CONNECTORS,
        "Composio is not listed on this server",
        "Ask your admin to turn the Composio connector on.",
        None,
    )]
}

/// The open dialog, if any, and the open confirmation above it.
fn overlays(s: &App, k: &Kit, layer: &mut Vec<El>) {
    if let Some(id) = &s.session.integration_open {
        sheet::view(s, k, id, layer);
    } else if let Some(slug) = &s.session.marketplace_open {
        market::plugin(s, k, slug, layer);
    }
    market::integrity_dialog(s, k, layer);
    accounts::session_confirms(s, k, layer);
    let Some(confirm) = &s.ui.integrations.confirm else {
        return;
    };
    let (question, yes) = match confirm {
        Confirm::Disconnect(_) => ("Disconnect this account?".to_owned(), "Disconnect"),
        Confirm::RemoveSecrets(_) => (
            "Delete the saved credentials from the server?".to_owned(),
            "Delete",
        ),
        Confirm::SignOut(id) => (
            format!(
                "Sign out of your {} account?",
                integrations::connector_title(id)
            ),
            "Sign out",
        ),
        Confirm::OneDrive => (
            "Disconnect OneDrive for this account?".to_owned(),
            "Disconnect",
        ),
        Confirm::ComposioUnlink(_) => ("Disconnect this app?".to_owned(), "Disconnect"),
        Confirm::ComposioRemoveKey => (
            "Forget your Composio key? Bots will lose access to these apps.".to_owned(),
            "Forget key",
        ),
        Confirm::Uninstall(slug) => {
            let name = s
                .session
                .state
                .marketplace_detail
                .as_ref()
                .map_or_else(|| slug.clone(), |d| d.plugin.name.clone());
            (
                format!("Uninstall {name}? Its saved values are removed."),
                "Uninstall",
            )
        }
        Confirm::DeleteMcp(slug) => (
            format!("Delete the custom MCP server {slug}? Its saved key is removed."),
            "Delete",
        ),
        Confirm::Mail(label) => {
            let label = if label.is_empty() { "default" } else { label };
            (
                format!("Disconnect '{label}' and delete saved credentials?"),
                "Disconnect",
            )
        }
        Confirm::WhatsApp => (
            "Sign the spare number out? The linked device is removed on WhatsApp and its session is deleted here."
                .to_owned(),
            "Sign out",
        ),
        Confirm::RemoveBot(id) => (
            format!(
                "Remove {} from your team? Add to my team brings it back.",
                s.session.bot_display_name(id)
            ),
            "Remove",
        ),
    };
    parts::confirm(
        k,
        layer,
        "confirm",
        &question,
        yes,
        |a| a.ui.integrations.confirm = None,
        accept,
    );
}

fn accept(app: &mut App, tx: &mut Tx) {
    let Some(confirm) = app.ui.integrations.confirm.take() else {
        return;
    };
    let session = &mut app.session;
    match confirm {
        Confirm::Disconnect(id) => session.panel.disconnect_connector(&id),
        Confirm::RemoveSecrets(id) => session.panel.remove_connector_secrets(&id),
        Confirm::SignOut(id) => session.sign_out_connector(id),
        Confirm::OneDrive => session.panel.disconnect_onedrive(),
        Confirm::ComposioUnlink(account) => session.panel.composio_unlink(&account),
        Confirm::ComposioRemoveKey => session.panel.composio_remove_key(),
        Confirm::Uninstall(slug) => {
            session.plugin_action(slug, serabot_desktop::marketplace::PluginAction::Uninstall)
        }
        Confirm::DeleteMcp(slug) => market::delete_server(app, tx, slug),
        Confirm::Mail(account) => mail::disconnect(app, tx, account),
        Confirm::WhatsApp => phone::sign_out(app, tx),
        Confirm::RemoveBot(id) => session.remove_shipped_bot(id),
    }
}
