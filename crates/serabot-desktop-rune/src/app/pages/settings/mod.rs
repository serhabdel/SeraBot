//! The settings hub: a grouped, searchable list of every `SettingsSection` on
//! the left, one group of settings on the right.

mod account;
mod computer;
mod connections;
mod custom_tools;
mod members;
mod preferences;
mod remote;
mod rules;
mod safety;
mod scenes;
mod tools;
mod ui;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rune::{Cx, El, Key, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, TextInput};

use serabot_desktop::session::{Section, SettingsGroup, SettingsSection};

use crate::app::{App, Scene, icons, pages, theme, widgets};
use remote::Remote;

/// View-only state: what is typed, what is open, and what the page fetched.
#[derive(Default)]
pub struct State {
    search: TextEdit,
    remote: Remote,
    confirm: Option<Confirm>,
    /// Frames keep coming until then, so session answers show up.
    watch: Option<Instant>,
    prefs: preferences::Forms,
    connections: connections::Forms,
    computer: computer::Forms,
    safety: safety::Forms,
    rules: rules::Forms,
    members: members::Forms,
    tools: tools::Forms,
    account: account::Forms,
}

pub const SCENES: &[Scene] = scenes::SCENES;

/// A destructive or sensitive act waiting for a second press.
#[derive(Clone, PartialEq, Eq)]
enum Confirm {
    SignOut,
    ImportOverwrite,
    RemoveFolder(String),
    DeleteMem0Key,
    AlwaysApprove(String),
    RevokeStandingGrant(String),
    DeleteBoundary(String),
    DeleteEval(String),
    DeleteTool(String),
    DeletePrompt(String),
    RevokeInvite(String),
    DisableMember(String, String),
    RevokeProviderGrant(String, String),
    ResetLimits,
    DeleteGovernanceProfile(String),
}

impl Confirm {
    /// Title, explanation, confirm label.
    fn copy(&self) -> (&'static str, String, &'static str) {
        match self {
            Self::SignOut => (
                "Sign out?",
                "Sign out and remove the saved session from this device?".into(),
                "Sign out",
            ),
            Self::ImportOverwrite => (
                "Overwrite existing items?",
                "Items in your workspace with the same name are replaced by the ones in the file. This cannot be undone.".into(),
                "Choose file and overwrite",
            ),
            Self::RemoveFolder(id) => (
                "Remove folder?",
                format!("The bots can no longer see the folder {id}. Your files are not touched."),
                "Remove",
            ),
            Self::DeleteMem0Key => (
                "Remove the Mem0 key?",
                "Memory stops using Mem0 until you save a key again.".into(),
                "Remove key",
            ),
            Self::AlwaysApprove(_) => (
                "Always allow this?",
                "The same action to the same destination runs without asking again. You can revoke it under standing grants.".into(),
                "Confirm Always",
            ),
            Self::RevokeStandingGrant(_) => (
                "Revoke standing grant?",
                "The bot asks for your OK again before it does this.".into(),
                "Confirm revoke",
            ),
            Self::DeleteBoundary(_) => (
                "Delete boundary rule?",
                "Tool calls are no longer checked against this rule.".into(),
                "Delete rule",
            ),
            Self::DeleteEval(_) => (
                "Delete guardrail test?",
                "The test case and its last result are removed.".into(),
                "Delete test",
            ),
            Self::DeleteTool(slug) => (
                "Delete custom tool?",
                format!("The tool custom.{slug} is removed. Bots can no longer call it."),
                "Delete tool",
            ),
            Self::DeletePrompt(slash) => (
                "Delete prompt?",
                format!("The prompt /{slash} is removed from your library."),
                "Delete prompt",
            ),
            Self::RevokeInvite(_) => (
                "Revoke invite?",
                "The code stops working at once.".into(),
                "Revoke invite",
            ),
            Self::DisableMember(_, name) => (
                "Disable member?",
                format!("{name} can no longer sign in until you enable them again."),
                "Disable",
            ),
            Self::RevokeProviderGrant(..) => (
                "Revoke provider access?",
                "That member can no longer use this shared provider.".into(),
                "Revoke access",
            ),
            Self::ResetLimits => (
                "Reset work limits?",
                "Your own limits are replaced by the server defaults.".into(),
                "Reset to default",
            ),
            Self::DeleteGovernanceProfile(name) => (
                "Delete governance profile?",
                format!("The profile '{name}' is removed. Bots keep their current settings."),
                "Delete profile",
            ),
        }
    }
}

/// Keeps frames coming for a while, so the answer to a session request shows.
fn watch(app: &mut App) {
    app.ui.settings.watch = Some(Instant::now() + Duration::from_secs(8));
}

fn confirm_run(app: &mut App, tx: &mut rune::Tx) {
    let Some(confirm) = app.ui.settings.confirm.take() else {
        return;
    };
    watch(app);
    match confirm {
        Confirm::SignOut => app.session.sign_out(),
        Confirm::ImportOverwrite => account::pick_import(app, tx, "overwrite"),
        Confirm::RemoveFolder(id) => app.session.remove_local_folder(&id),
        Confirm::DeleteMem0Key => app.session.delete_mem0_key(),
        Confirm::AlwaysApprove(id) => safety::approve_always(app, id),
        Confirm::RevokeStandingGrant(id) => app.session.revoke_standing_grant(id),
        Confirm::DeleteBoundary(id) => rules::delete_boundary(app, id),
        Confirm::DeleteEval(id) => rules::delete_eval(app, id),
        Confirm::DeleteTool(slug) => custom_tools::delete_tool(app, slug),
        Confirm::DeletePrompt(slash) => tools::delete_prompt(app, slash),
        Confirm::RevokeInvite(id) => members::revoke_invite(app, id),
        Confirm::DisableMember(id, _) => members::set_member(app, id, false),
        Confirm::RevokeProviderGrant(grantee, provider) => {
            members::revoke_grant(app, grantee, provider)
        }
        Confirm::ResetLimits => safety::reset_limits(app),
        Confirm::DeleteGovernanceProfile(id) => safety::delete_governance_profile(app, &id),
    }
}

fn dialog(app: &App, k: &Kit, layer: &mut Vec<El>) {
    // Unlinking is confirmed by the session, so its dialog follows that flag.
    if app.session.telegram.confirm_unlink {
        Dialog::new("settings-unlink", "Unlink this chat?")
            .description("Messages from it will be ignored until you link again.")
            .width(420.0)
            .fit()
            .open(true)
            .on_close(|s: &mut App| s.session.cancel_unlink_telegram())
            .child(footer(
                ui::ghost(k, "Cancel", |s| s.session.cancel_unlink_telegram()),
                Button::new("Unlink")
                    .variant(ButtonVariant::Danger)
                    .on_press(|s: &mut App| {
                        watch(s);
                        s.session.confirm_unlink_telegram();
                    })
                    .build(k)
                    .key("confirm-yes"),
            ))
            .build(k, layer);
        return;
    }
    let Some(confirm) = &app.ui.settings.confirm else {
        return;
    };
    let (title, description, label) = confirm.copy();
    Dialog::new("settings-confirm", title)
        .description(description)
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.ui.settings.confirm = None)
        .child(footer(
            ui::ghost(k, "Cancel", |s| s.ui.settings.confirm = None),
            Button::new(label)
                .variant(ButtonVariant::Danger)
                .on_press(confirm_run)
                .build(k)
                .key("confirm-yes"),
        ))
        .build(k, layer);
}

fn footer(cancel: El, confirm: El) -> El {
    row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .pt(8.0)
        .child(cancel)
        .child(confirm)
}

fn visible(app: &App, section: SettingsSection) -> bool {
    let mem0 = app
        .session
        .state
        .memory_settings
        .as_ref()
        .is_some_and(|view| view.mem0.available);
    section.visible_with_memory(app.session.is_admin(), mem0)
}

/// Sections matching the search box, best first.
fn matches(app: &App) -> Vec<SettingsSection> {
    let needle = app.ui.settings.search.text.trim();
    let mut hits: Vec<(i32, SettingsSection)> = SettingsSection::ALL
        .into_iter()
        .filter(|s| visible(app, *s))
        .filter_map(|s| {
            serabot_desktop::picker_search::best_score(
                needle,
                &[(s.label(), 4), (s.description(), 2), (s.keywords(), 1)],
            )
            .map(|score| (score, s))
        })
        .collect();
    hits.sort_by_key(|(score, _)| -*score);
    hits.into_iter().map(|(_, s)| s).collect()
}

fn open(app: &mut App, section: SettingsSection) {
    app.ui.settings.confirm = None;
    app.session.open_settings_section(section);
    watch(app);
}

fn nav_row(app: &App, k: &Kit, section: SettingsSection) -> El {
    let selected = app.session.settings_section == section;
    let mut item = row()
        .key(format!("settings-nav-{}", section.label()))
        .role("button")
        .label(section.label())
        .focusable(true)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .px(10.0)
        .radius(k.radius.md)
        .hover_fill(k.c.hover)
        .on_press(move |s: &mut App| open(s, section))
        .child(
            text(section.label())
                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                .color(if selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    if selected {
        item = item
            .fill(k.c.layer_02)
            .child(rune::icon(&icons::CHEVRON_RIGHT, 12.0).color(k.c.icon_muted));
    }
    item
}

fn nav(app: &App, k: &Kit) -> El {
    let state = &app.ui.settings;
    let search = TextInput::new(&state.search)
        .label("Search settings")
        .placeholder("Search settings\u{2026}")
        .width(None)
        .on_edit(|s: &mut App| &mut s.ui.settings.search)
        .on_submit(|s: &mut App, _| {
            if let Some(first) = matches(s).first().copied() {
                s.ui.settings.search = TextEdit::default();
                open(s, first);
            }
        })
        .on_key(|s: &mut App, event, _| {
            let clear = event.key == Key::Escape && !s.ui.settings.search.text.is_empty();
            if clear {
                s.ui.settings.search = TextEdit::default();
            }
            clear
        })
        .build(k)
        .key("settings-search");

    let mut list = col().w_full().gap(2.0).px(8.0).pb(16.0);
    if state.search.text.trim().is_empty() {
        for group in SettingsGroup::ALL {
            list = list.child(
                text(group.label())
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .px(10.0)
                    .pt(12.0)
                    .pb(4.0)
                    .role("heading"),
            );
            for section in SettingsSection::ALL {
                if section.group() == group && visible(app, section) {
                    list = list.child(nav_row(app, k, section));
                }
            }
        }
    } else {
        let hits = matches(app);
        if hits.is_empty() {
            list = list.child(
                ui::small(
                    k,
                    format!("No setting matches \"{}\".", state.search.text.trim()),
                )
                .px(10.0)
                .pt(12.0),
            );
        }
        for section in hits {
            list = list.child(nav_row(app, k, section));
        }
    }

    col()
        .w(212.0)
        .h_full()
        .label("Settings sections")
        .child(el().w_full().padding(8.0).pt(16.0).child(search))
        .child(widgets::scroll(k, "settings-nav-scroll", list))
}

/// The blocks of one group, under its title.
fn group(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let section = app.session.settings_section;
    let blocks = if !visible(app, section) {
        vec![widgets::empty(
            k,
            &icons::LOCK,
            "Admins only",
            "Ask an admin of this server if you need something from here.",
            None,
        )]
    } else {
        match section {
            SettingsSection::Account => account::account(app, k),
            SettingsSection::Admin => account::admin(app, k),
            SettingsSection::About => account::about(app, k),
            SettingsSection::Appearance => preferences::appearance(app, k),
            SettingsSection::Notifications => preferences::notifications(app, k),
            SettingsSection::Chat => preferences::chat(app, k),
            SettingsSection::Voice => preferences::voice(app, k),
            SettingsSection::LocalFolders => connections::local_folders(app, k),
            SettingsSection::Telegram => connections::telegram(app, k),
            SettingsSection::WebSearch => connections::web_search(app, k),
            SettingsSection::Tools => tools::view(app, k),
            SettingsSection::ComputerControl => computer::view(app, k, cx, layer),
            SettingsSection::Safety => safety::view(app, k),
            SettingsSection::Members => members::members(app, k),
            SettingsSection::Audit => members::audit(app, k),
            _ => Vec::new(),
        }
    };
    let head = col()
        .w_full()
        .gap(4.0)
        .child(
            text(section.label())
                .font(theme::PAGE_TITLE)
                .color(k.c.text_base)
                .wrap()
                .role("heading"),
        )
        .child(widgets::muted(k, section.description()));
    let content = col()
        .w_full()
        .max_w(760.0)
        .gap(16.0)
        .padding(20.0)
        .child(head)
        .children(blocks);
    widgets::scroll(
        k,
        &format!("settings-content-{}", section.label()),
        col().w_full().items_center().child(content),
    )
}

/// Sections that are whole pages of their own.
fn other_page(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> Option<El> {
    Some(match app.session.settings_section {
        SettingsSection::Memory => {
            let memory = pages::memory::view(app, k, cx, layer);
            match preferences::mem0(app, k) {
                Some(card) => col()
                    .w_full()
                    .h_full()
                    .child(col().w_full().grow(1.0).min_h(0.0).child(memory))
                    .child(el().w_full().px(20.0).pb(16.0).child(card)),
                None => memory,
            }
        }
        SettingsSection::Integrations => pages::integrations::view(app, k, cx, layer),
        SettingsSection::Providers => pages::providers::view(app, k, cx, layer),
        SettingsSection::Vault => pages::vault::view(app, k, cx, layer),
        SettingsSection::Usage => pages::usage::view(app, k, cx, layer),
        SettingsSection::Logs => pages::logs::view(app, k, cx, layer),
        _ => return None,
    })
}

fn save_bar(app: &App, k: &Kit) -> Option<El> {
    let section = app.session.settings_section;
    if !app.session.settings_dirty.contains(&section) {
        return None;
    }
    Some(
        row()
            .key("settings-save-bar")
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .px(20.0)
            .py(10.0)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_weak)
            .child(
                ui::strong(k, format!("Unsaved changes in {}", section.label()))
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(ui::ghost(k, "Discard", safety::discard_limits).key("bar-discard"))
            .child(
                Button::new("Save")
                    .variant(ButtonVariant::Submit)
                    .on_press(safety::save_limits)
                    .build(k)
                    .key("bar-save"),
            ),
    )
}

pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let session = &app.session;
    let section = session.settings_section;
    let state = &app.ui.settings;
    let watching = state.watch.is_some_and(|until| Instant::now() < until);
    if watching
        || state.remote.any_busy()
        || session.telegram.loading
        || session.telegram.linking
        || session.voice.loading
        || session.status.loading
        || session.sign_out.in_flight
        || session.update.checking
    {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        cx.wake_at_unix(now + 150);
    }

    let content = match other_page(app, k, cx, layer) {
        Some(page) => page,
        None => group(app, k, cx, layer),
    };
    let mut pane = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        // Each group loads what it shows the first time it is opened.
        .child(ui::once(
            format!("settings-load-{}", section.label()),
            move |s: &mut App, _| load(s, section),
        ))
        .child(col().w_full().grow(1.0).min_h(0.0).child(content));
    if let Some(bar) = save_bar(app, k) {
        pane = pane.child(bar);
    }
    dialog(app, k, layer);

    row()
        .w_full()
        .h_full()
        .child(nav(app, k))
        .child(el().w(1.0).h_full().fill(k.c.border_weak))
        .child(pane)
}

/// Asks for what a group shows. Without a sign-in nothing is asked.
fn load(app: &mut App, section: SettingsSection) {
    if app.session.section != Section::Settings || app.session.credentials.is_none() {
        return;
    }
    watch(app);
    match section {
        SettingsSection::LocalFolders => {
            app.session.want_folder_stats();
            connections::load_relay(app);
        }
        SettingsSection::Telegram => app.session.refresh_telegram(),
        SettingsSection::Voice => app.session.load_voice(),
        SettingsSection::Chat => app.session.load_turn_limits(),
        SettingsSection::Memory => app.session.load_memory_settings(),
        SettingsSection::Admin => app.session.refresh_status(),
        SettingsSection::Safety => safety::load(app),
        SettingsSection::Tools => tools::load(app),
        SettingsSection::ComputerControl => computer::load(app),
        SettingsSection::Members => members::load_members(app),
        SettingsSection::Audit => members::load_audit(app),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
