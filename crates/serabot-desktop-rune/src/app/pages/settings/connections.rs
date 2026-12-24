//! Local folders (with the network relay), Telegram and web search keys.

use std::sync::atomic::Ordering;

use rune::{El, col, row, text};
use rune_kit::{ButtonVariant, Checkbox, Kit};

use serabot_desktop::local_folders::{BotScope, FolderMode, LocalFolder, notice_is_error};
use serabot_desktop::session::{SettingsSection, ToastTone};

use super::ui::{self, Tone};
use super::{Confirm, open, watch};
use crate::app::{App, widgets};

#[derive(Default)]
pub struct Forms {
    filter: rune::TextEdit,
    /// The bots picked for a folder before it was opened to every bot again.
    remembered: std::collections::HashMap<String, Vec<String>>,
}

// Local folders.

fn set_scope(app: &mut App, id: &str, scoped: bool) {
    let Some(folder) = app.session.local_folders.iter().find(|f| f.id == id) else {
        return;
    };
    let current = folder.bots.clone();
    let remembered = &mut app.ui.settings.connections.remembered;
    let next = match (current, scoped) {
        (BotScope::Only { bots }, false) => {
            remembered.insert(id.to_owned(), bots);
            BotScope::All
        }
        (BotScope::All, true) => BotScope::Only {
            bots: remembered.get(id).cloned().unwrap_or_default(),
        },
        _ => return,
    };
    app.session.set_local_folder_bots(id, next);
}

fn toggle_bot(app: &mut App, id: &str, bot: &str) {
    let Some(folder) = app.session.local_folders.iter().find(|f| f.id == id) else {
        return;
    };
    let BotScope::Only { mut bots } = folder.bots.clone() else {
        return;
    };
    match bots.iter().position(|b| b == bot) {
        Some(at) => {
            bots.remove(at);
        }
        None => bots.push(bot.to_owned()),
    }
    app.session
        .set_local_folder_bots(id, BotScope::Only { bots });
}

fn scope_picker(app: &App, k: &Kit, folder: &LocalFolder) -> El {
    let id = folder.id.clone();
    let (scoped, chosen) = match &folder.bots {
        BotScope::All => (false, Vec::new()),
        BotScope::Only { bots } => (true, bots.clone()),
    };
    let only = if scoped {
        format!("Only these bots ({})", chosen.len())
    } else {
        "Only these bots".to_owned()
    };
    let pick_id = id.clone();
    let mut picker = col().w_full().gap(8.0).child(ui::choices(
        k,
        &format!("scope-{id}"),
        "Bots that can use this folder",
        &["All bots", &only],
        Some(usize::from(scoped)),
        move |s: &mut App, i, _| set_scope(s, &pick_id, i == 1),
    ));
    if !scoped {
        return picker;
    }
    let enabled: Vec<String> = app
        .session
        .state
        .listed_bots
        .iter()
        .filter(|b| b.enabled)
        .map(|b| b.id.clone())
        .collect();
    if enabled.is_empty() {
        return picker.child(ui::small(k, "No enabled bots yet."));
    }
    let (all_id, all) = (id.clone(), enabled.clone());
    let clear_id = id.clone();
    picker = picker.child(ui::actions(vec![
        ui::row_button(
            k,
            format!("select-all-{id}"),
            "Select all",
            ButtonVariant::Ghost,
            true,
            move |s| {
                s.session
                    .set_local_folder_bots(&all_id, BotScope::Only { bots: all.clone() })
            },
        ),
        ui::row_button(
            k,
            format!("clear-{id}"),
            "Clear",
            ButtonVariant::Ghost,
            true,
            move |s| {
                s.session
                    .set_local_folder_bots(&clear_id, BotScope::Only { bots: Vec::new() })
            },
        ),
    ]));
    let mut list = row().w_full().flex_wrap().gap(12.0);
    for bot in enabled {
        let on = chosen.contains(&bot);
        let (folder_id, bot_id) = (id.clone(), bot.clone());
        list = list.child(
            Checkbox::new(on)
                .label(app.session.bot_display_name(&bot))
                .on_toggle(move |s: &mut App| toggle_bot(s, &folder_id, &bot_id))
                .build(k)
                .key(format!("bot-{id}-{bot}")),
        );
    }
    picker.child(list)
}

fn folder_block(app: &App, k: &Kit, folder: &LocalFolder) -> El {
    let id = folder.id.clone();
    let stats = app
        .session
        .folder_stats
        .get(&folder.id)
        .map(|s| s.label())
        .unwrap_or_else(|| "Counting\u{2026}".into());
    let access = if folder.mode == FolderMode::ReadWrite {
        "bots can read and, with approval, write"
    } else {
        "bots can only read"
    };
    let mode_id = id.clone();
    let remove = id.clone();
    col()
        .key(format!("folder-{id}"))
        .w_full()
        .gap(8.0)
        .child(ui::divider(k))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(ui::strong(k, folder.id.clone()))
                        .child(
                            text(folder.path.clone())
                                .font(k.ty.small.mono())
                                .color(k.c.text_muted)
                                .wrap()
                                .w_full(),
                        )
                        .child(ui::small(k, format!("{stats} \u{b7} {access}"))),
                )
                .child(ui::row_button(
                    k,
                    format!("remove-{id}"),
                    "Remove",
                    ButtonVariant::Ghost,
                    true,
                    move |s| s.ui.settings.confirm = Some(Confirm::RemoveFolder(remove.clone())),
                )),
        )
        .child(ui::choices(
            k,
            &format!("access-{id}"),
            "Access",
            &["Read only", "Read and write"],
            Some(usize::from(folder.mode == FolderMode::ReadWrite)),
            move |s: &mut App, i, _| {
                s.session.set_local_folder_mode(
                    &mode_id,
                    if i == 1 {
                        FolderMode::ReadWrite
                    } else {
                        FolderMode::Read
                    },
                )
            },
        ))
        .child(scope_picker(app, k, folder))
}

fn folders_card(app: &App, k: &Kit) -> El {
    let session = &app.session;
    let folders = &session.local_folders;
    let forms = &app.ui.settings.connections;
    let mut aside = Vec::new();
    if !folders.is_empty() {
        aside.push(ui::chip(k, Tone::Muted, folders.len().to_string()));
    }
    if session.local_agent_running() {
        aside.push(ui::chip(k, Tone::Ok, "Connected to your bots"));
    }
    let mut body = vec![ui::small(
        k,
        "Local PC folders are directories on this machine. OneDrive cloud storage is connected separately under Integrations.",
    )];
    if let Some(notice) = &session.local_notice {
        body.push(if notice_is_error(notice) {
            ui::error(k, notice)
        } else {
            ui::notice(k, notice)
        });
    }
    if folders.len() > 2 {
        body.push(ui::field(
            k,
            "Filter folders",
            &forms.filter,
            "Name or path",
            |s| &mut s.ui.settings.connections.filter,
        ));
    }
    if folders.is_empty() {
        body.push(ui::body(
            k,
            "No folders allowed. The bots cannot see anything on this PC.",
        ));
    }
    let needle = forms.filter.text.trim().to_lowercase();
    for folder in folders.iter().filter(|f| {
        needle.is_empty()
            || f.id.to_lowercase().contains(&needle)
            || f.path.to_lowercase().contains(&needle)
    }) {
        body.push(folder_block(app, k, folder));
    }
    let mut buttons = vec![ui::button(
        k,
        "Add folder\u{2026}",
        ButtonVariant::Submit,
        true,
        |s| {
            watch(s);
            s.session.pick_local_folder();
        },
    )];
    if !folders.is_empty() {
        buttons.push(ui::neutral(k, "Recount", |s| {
            watch(s);
            s.session.recount_folders();
        }));
    }
    body.push(ui::actions(buttons));
    body.push(ui::small(
        k,
        "Writes always ask for your approval. Links, junctions, and files like .env or private keys are never shared. If this app is closed, the bots get a clear error instead.",
    ));
    ui::card(
        k,
        "Local folders",
        "Allow bots to browse, search, and read folders on this PC (writes always require approval).",
        aside,
        body,
    )
}

// Network relay.

pub fn load_relay(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "relay",
        "Could not load the relay settings.",
        |_, creds| serabot_desktop::net_relay::get_settings(creds),
        |data, view| data.relay = Some(view),
    );
}

/// The providers the server marks as selected.
fn selected_providers(view: &serde_json::Value) -> Vec<String> {
    view["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["selected"].as_bool().unwrap_or(false))
        .filter_map(|p| p["kind"].as_str().map(str::to_owned))
        .collect()
}

fn save_relay(app: &mut App, enabled: bool, providers: Vec<String>) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "relay",
        "Could not change the relay.",
        move |_, creds| serabot_desktop::net_relay::put_settings(creds, enabled, &providers),
        |data, view| data.relay = Some(view),
    );
}

fn set_relay(app: &mut App, enabled: bool) {
    let mut providers = app
        .ui
        .settings
        .remote
        .lock()
        .relay
        .as_ref()
        .map(selected_providers)
        .unwrap_or_default();
    // Turning on with nothing chosen would relay nothing.
    if enabled && providers.is_empty() {
        providers = vec!["google-antigravity".into()];
    }
    save_relay(app, enabled, providers);
}

fn toggle_provider(app: &mut App, kind: &str) {
    let Some(mut providers) = app
        .ui
        .settings
        .remote
        .lock()
        .relay
        .as_ref()
        .map(selected_providers)
    else {
        return;
    };
    match providers.iter().position(|p| p == kind) {
        Some(at) => {
            providers.remove(at);
        }
        None => providers.push(kind.to_owned()),
    }
    save_relay(app, true, providers);
}

fn bytes(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{} KB", n / 1024)
    } else {
        format!("{n} B")
    }
}

fn relay_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let busy = data.is_busy("relay");
    let stats = app.session.net_relay_stats();
    let (streams, up, down) = stats
        .as_ref()
        .map(|s| {
            (
                s.streams.load(Ordering::Relaxed),
                s.bytes_up.load(Ordering::Relaxed),
                s.bytes_down.load(Ordering::Relaxed),
            )
        })
        .unwrap_or_default();
    let enabled = data
        .relay
        .as_ref()
        .and_then(|v| v["enabled"].as_bool())
        .unwrap_or(false);
    let chip = if !enabled {
        ui::chip(k, Tone::Muted, "Off")
    } else if stats.is_none() {
        ui::chip(k, Tone::Warn, "On, this PC is not connected")
    } else if streams > 0 {
        ui::chip(k, Tone::Ok, "Relaying now")
    } else {
        ui::chip(k, Tone::Ok, "On, ready")
    };
    let mut body = vec![ui::small(
        k,
        "Only the listed provider hosts can be reached, never your home network. When this PC is off, those providers fail over to the next route.",
    )];
    if let Some(Err(error)) = data.notes.get("relay") {
        body.push(ui::error(k, error));
    }
    let aside = if data.relay.is_some() {
        vec![chip]
    } else {
        Vec::new()
    };
    match &data.relay {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::actions(vec![ui::neutral(
            k,
            "Load relay settings",
            load_relay,
        )])),
        Some(view) => {
            body.push(ui::toggle(
                k,
                "relay-enabled",
                "Route model traffic through this PC",
                "",
                enabled,
                move |s| set_relay(s, !enabled),
            ));
            let mut list = row().w_full().flex_wrap().gap(12.0);
            for provider in view["providers"].as_array().into_iter().flatten() {
                let kind = provider["kind"].as_str().unwrap_or_default().to_owned();
                let label = provider["label"].as_str().unwrap_or(&kind).to_owned();
                let on = provider["selected"].as_bool().unwrap_or(false);
                let pick = kind.clone();
                list = list.child(
                    Checkbox::new(on)
                        .label(label)
                        .on_toggle(move |s: &mut App| {
                            if enabled {
                                toggle_provider(s, &pick);
                            }
                        })
                        .build(k)
                        .key(format!("relay-{kind}"))
                        .opacity(if enabled { 1.0 } else { 0.5 }),
                );
            }
            body.push(list);
            if !enabled {
                body.push(ui::small(k, "Turn the relay on to choose providers."));
            }
            body.push(ui::small(
                k,
                format!(
                    "{streams} open \u{b7} {} sent \u{b7} {} received",
                    bytes(up),
                    bytes(down)
                ),
            ));
            let mut buttons = vec![ui::neutral(k, "Refresh", load_relay).key("relay-refresh")];
            if enabled {
                buttons.push(ui::ghost(k, "Stop relaying", |s| set_relay(s, false)));
            }
            body.push(ui::actions(buttons));
            body.push(ui::small(
                k,
                "Provider terms apply to how you use your account.",
            ));
        }
    }
    ui::card(
        k,
        "Network relay",
        "Selected providers reach the internet from this PC while the app is open, encrypted end-to-end.",
        aside,
        body,
    )
}

pub fn local_folders(app: &App, k: &Kit) -> Vec<El> {
    vec![folders_card(app, k), relay_card(app, k)]
}

// Telegram.

pub fn telegram(app: &App, k: &Kit) -> Vec<El> {
    let telegram = &app.session.telegram;
    let mut body = Vec::new();
    if let Some(error) = &telegram.error {
        body.push(ui::error(k, error));
    }
    let refresh = ui::ghost(k, "Refresh status", |s| {
        watch(s);
        s.session.refresh_telegram();
    });
    let mut aside = Vec::new();
    match &telegram.status {
        None => {
            if telegram.error.is_none() && (telegram.loading || !telegram.loaded) {
                body.push(ui::skeleton(k));
            }
            body.push(ui::actions(vec![refresh]));
        }
        Some(status) => {
            aside.push(if status.linked {
                ui::chip(k, Tone::Ok, "Linked")
            } else {
                ui::chip(k, Tone::Muted, "Not linked")
            });
            if !status.enabled {
                body.push(ui::body(
                    k,
                    "Telegram is turned off on this server. Ask an admin to turn it on.",
                ));
            }
            if status.linked {
                if let Some(chat) = status.chat_label() {
                    body.push(ui::kv(k, "Linked chat", chat));
                }
                if let Some(at) = &status.linked_at {
                    body.push(ui::kv(
                        k,
                        "Linked on",
                        at.get(..10).unwrap_or(at).to_owned(),
                    ));
                }
                body.push(ui::actions(vec![
                    ui::button(
                        k,
                        "Unlink",
                        ButtonVariant::Neutral,
                        !telegram.unlinking,
                        |s| s.session.request_unlink_telegram(),
                    ),
                    refresh,
                ]));
            } else {
                if let Some(link) = &telegram.link {
                    let command = link.command();
                    body.push(ui::body(k, "Send this to the bot on Telegram:"));
                    body.push(
                        row()
                            .w_full()
                            .items_center()
                            .gap(8.0)
                            .child(
                                text(command.clone())
                                    .font(k.ty.body.mono())
                                    .color(k.c.text_base)
                                    .wrap()
                                    .grow(1.0)
                                    .min_w(0.0),
                            )
                            .child(ui::button_tx(
                                k,
                                "Copy",
                                ButtonVariant::Neutral,
                                true,
                                move |s, tx| {
                                    tx.copy(command.clone());
                                    s.session.push_toast(ToastTone::Ok, "Command copied.");
                                },
                            )),
                    );
                    if let Some(instructions) = &link.instructions {
                        body.push(ui::small(k, instructions.clone()));
                    }
                    body.push(ui::small(
                        k,
                        "The code works once and expires 10 minutes after it was requested. After sending it, press Refresh status.",
                    ));
                }
                body.push(ui::actions(vec![
                    ui::button(
                        k,
                        if telegram.linking {
                            "Asking for a code\u{2026}"
                        } else {
                            "Link Telegram"
                        },
                        ButtonVariant::Submit,
                        status.enabled && !telegram.linking,
                        |s| {
                            watch(s);
                            s.session.link_telegram();
                        },
                    ),
                    refresh,
                ]));
            }
        }
    }
    vec![ui::card(
        k,
        "Telegram",
        "Talk to your bots from a Telegram chat.",
        aside,
        body,
    )]
}

// Web search.

pub fn web_search(app: &App, k: &Kit) -> Vec<El> {
    let session = &app.session;
    let state = &session.state;
    let admin = session.is_admin();
    let mut body = Vec::new();
    if let Some(error) = &session.admin_error {
        body.push(ui::error(k, error));
    }
    if let Some(done) = &session.admin_notice {
        body.push(ui::notice(k, done));
    }
    if !admin {
        body.push(ui::body(
            k,
            "Only an admin can turn web search connectors on or off.",
        ));
    }
    let rows: Vec<_> = state
        .connectors
        .iter()
        .filter(|c| c.id == "tavily" || c.id == "firecrawl")
        .collect();
    if !state.connectors_loaded && rows.is_empty() {
        body.push(ui::skeleton(k));
    } else if rows.is_empty() {
        body.push(widgets::empty(
            k,
            &crate::app::icons::GLOBE,
            "No web search connectors",
            "This server does not offer web search. Ask an admin to update it.",
            None,
        ));
    }
    for connector in rows {
        let id = connector.id.clone();
        let name = if id == "tavily" {
            "Tavily Search"
        } else {
            "Firecrawl"
        };
        let draft = session.connector_drafts.get(&id);
        let enabled = draft.map_or(connector.enabled, |d| d.enabled);
        let saving = draft.is_some_and(|d| d.saving);
        let keyed = connector
            .secrets
            .get("api_key")
            .is_some_and(|s| s.configured);
        let toggle_id = id.clone();
        let save_id = id.clone();
        let mut line = col()
            .w_full()
            .gap(8.0)
            .child(ui::divider(k))
            .child(ui::actions(vec![
                if keyed {
                    ui::chip(k, Tone::Ok, "API key saved")
                } else {
                    ui::chip(k, Tone::Muted, "No API key")
                },
                if enabled {
                    ui::chip(k, Tone::Ok, "On")
                } else {
                    ui::chip(k, Tone::Muted, "Off")
                },
            ]));
        line = if admin {
            line.child(ui::toggle(
                k,
                &format!("web-{id}"),
                name,
                "",
                enabled,
                move |s| s.session.set_connector_enabled(&toggle_id, !enabled),
            ))
        } else {
            line.child(ui::strong(k, name))
        };
        if admin && enabled != connector.enabled {
            line = line.child(ui::actions(vec![ui::row_button(
                k,
                format!("web-save-{id}"),
                "Save",
                ButtonVariant::Submit,
                !saving && session.can_admin(),
                move |s| {
                    watch(s);
                    s.session.save_connector(save_id.clone());
                },
            )]));
        }
        body.push(line);
    }
    body.push(ui::small(k, "API keys are saved on the Integrations page."));
    body.push(ui::actions(vec![ui::neutral(
        k,
        "Open Integrations",
        |s| open(s, SettingsSection::Integrations),
    )]));
    vec![ui::card(
        k,
        "Web search",
        "Which search services your bots may use.",
        vec![],
        body,
    )]
}
