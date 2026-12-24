//! Things tied to a phone or an outside account: the WhatsApp linked device,
//! Telegram, social sites in the server browser and Google.

use std::sync::Arc;
use std::time::Duration;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{ButtonVariant, Kit, TextInput};
use serabot_desktop::integrations::WHATSAPP_PERSONAL_ID;
use serabot_desktop::session::Section;
use serabot_desktop::theme::Tone;
use serabot_desktop::whatsapp_link as wa;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{SocialBrowserStatus, SocialState, social_platforms};
use serde_json::Value;

use super::parts::{self, chip, note, styled};
use super::{Confirm, inbox, remote};
use crate::app::{theme, App, widgets};

const RISK: &str = "Unofficial WhatsApp client: the number can be banned. Use a spare number.";

#[derive(Default)]
pub struct WhatsApp {
    pub status: Option<Value>,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub phone: TextEdit,
    pub chats: TextEdit,
    pub new_chat: TextEdit,
    pub bulk: bool,
    polling: bool,
}

#[derive(Default)]
pub struct Social {
    pub status: Option<Result<SocialBrowserStatus, String>>,
    pub busy: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
}

/// Phone numbers from the text box: one per line, comma or semicolon.
pub fn parse_chats(value: &str) -> Vec<String> {
    value
        .split([',', '\n', ';'])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn allowlist(value: &Value) -> Vec<String> {
    value["allowlist"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|jid| {
                    let base = jid.split('@').next().unwrap_or(jid);
                    format!("+{}", base.strip_prefix('+').unwrap_or(base))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn digits(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

fn badge(state: &str, connected: bool) -> (Tone, &'static str) {
    match (state, connected) {
        ("linked", true) => (Tone::Ok, "Connected"),
        ("linked", false) => (Tone::Warn, "Linked, reconnecting"),
        ("pairing", _) => (Tone::Warn, "Waiting for your phone"),
        _ => (Tone::Muted, "Not linked"),
    }
}

fn apply_status(app: &mut App, tx: &mut Tx, result: Result<Value, String>) {
    let card = &mut app.ui.integrations.whatsapp;
    card.loading = false;
    match result {
        Ok(value) => {
            if !card.bulk {
                card.chats = TextEdit::new(allowlist(&value).join("\n"));
            }
            let pairing = value["status"] == "pairing";
            card.status = Some(value);
            card.error = None;
            // The pairing code changes every 20 seconds or so.
            if pairing
                && !card.polling
                && app.session.integration_open.as_deref() == Some(WHATSAPP_PERSONAL_ID)
            {
                app.ui.integrations.whatsapp.polling = true;
                remote::run(
                    app,
                    tx,
                    inbox,
                    |c| {
                        std::thread::sleep(Duration::from_secs(3));
                        wa::status(&c)
                    },
                    |a, tx, result| {
                        a.ui.integrations.whatsapp.polling = false;
                        apply_status(a, tx, result);
                    },
                );
            }
        }
        Err(error) => card.error = Some(error),
    }
}

/// Runs `job`, then shows the status it returns.
fn act(
    app: &mut App,
    tx: &mut Tx,
    job: impl FnOnce(&Credentials) -> Result<(), String> + Send + 'static,
    done: impl FnOnce(&mut WhatsApp) + 'static,
) {
    let card = &mut app.ui.integrations.whatsapp;
    if card.busy {
        return;
    }
    card.busy = true;
    card.error = None;
    remote::run(
        app,
        tx,
        inbox,
        move |c: Arc<Credentials>| {
            job(&c)?;
            wa::status(&c)
        },
        move |a, tx, result| {
            let card = &mut a.ui.integrations.whatsapp;
            card.busy = false;
            if result.is_ok() {
                done(card);
            }
            apply_status(a, tx, result);
        },
    );
}

pub fn refresh(app: &mut App, tx: &mut Tx) {
    app.ui.integrations.whatsapp.loading = true;
    remote::run(
        app,
        tx,
        inbox,
        |c| wa::status(&c),
        |a, tx, result| apply_status(a, tx, result),
    );
}

fn pair(app: &mut App, tx: &mut Tx) {
    let number = app.ui.integrations.whatsapp.phone.text.trim().to_owned();
    act(
        app,
        tx,
        move |c| wa::pair(c, (!number.is_empty()).then_some(number.as_str())).map(drop),
        |_| {},
    );
}

fn save_chats(app: &mut App, tx: &mut Tx, list: Vec<String>) {
    act(
        app,
        tx,
        move |c| wa::set_allowlist(c, &list).map(drop),
        |card| {
            card.new_chat = TextEdit::new("");
            card.bulk = false;
        },
    );
}

fn add_chat(app: &mut App, tx: &mut Tx) {
    let card = &mut app.ui.integrations.whatsapp;
    let candidate = card.new_chat.text.trim().to_owned();
    let Some(status) = &card.status else {
        card.error = Some("Wait for WhatsApp status to load before adding chats.".to_owned());
        return;
    };
    if candidate.is_empty() {
        return;
    }
    let mut list = allowlist(status);
    let wanted = digits(&candidate);
    if !wanted.is_empty() && list.iter().any(|n| digits(n) == wanted) {
        card.new_chat = TextEdit::new("");
        return;
    }
    list.push(candidate);
    save_chats(app, tx, list);
}

pub fn sign_out(app: &mut App, tx: &mut Tx) {
    act(
        app,
        tx,
        |c| wa::sign_out(c).map(drop),
        |card| {
            card.chats = TextEdit::new("");
            card.new_chat = TextEdit::new("");
            card.bulk = false;
        },
    );
}

pub fn whatsapp(s: &App, k: &Kit) -> El {
    let card = &s.ui.integrations.whatsapp;
    let value = card.status.clone().unwrap_or(Value::Null);
    let enabled = value["enabled"].as_bool().unwrap_or(false);
    let state = value["status"].as_str().unwrap_or("signed_out").to_owned();
    let connected = value["profile"]["connected"]
        .as_bool()
        .or_else(|| value["connected"].as_bool())
        .unwrap_or(false);
    let (tone, label) = badge(&state, connected);
    let risk = value["risk"].as_str().unwrap_or(RISK);
    let mut head = col().w_full().child(row().child(chip(k, tone, label)));
    if card.status.is_none() && !card.loading && s.session.credentials.is_some() {
        head = head.on_mount(refresh);
    }
    let mut out = col().w_full().gap(12.0).child(head);
    if state != "linked" {
        out = out.child(parts::warning(k, risk));
    }
    if card.status.is_some() && !enabled {
        out = out.child(note(
            k,
            "Linking is turned off on this server. The admin sets [whatsapp_link] enabled = true.",
        ));
    }
    if card.loading && card.status.is_none() {
        out = out.child(note(k, "Reading WhatsApp status…"));
    }
    if let Some(error) = &card.error {
        out = out
            .child(parts::error(k, error))
            .child(parts::actions(vec![parts::ghost(
                k,
                "wa-retry",
                "Try again",
                refresh,
            )]));
    }
    if state == "linked" {
        let name = value["profile"]["push_name"]
            .as_str()
            .or_else(|| value["push_name"].as_str())
            .unwrap_or("Linked WhatsApp Device");
        let phone = value["profile"]["phone"]
            .as_str()
            .or_else(|| value["phone"].as_str())
            .map_or_else(
                || "Phone syncing…".to_owned(),
                |n| format!("+{}", n.trim_start_matches('+')),
            );
        out = out
            .child(parts::body(k, name))
            .child(note(k, &phone))
            .child(parts::actions(vec![parts::ghost(
                k,
                "wa-refresh",
                "Refresh",
                refresh,
            )]));
    }
    if state == "pairing" {
        if let Some(code) = value["pairing"]["code"].as_str() {
            out = out.child(
                text(code.to_owned())
                    .font(theme::CODE_HERO)
                    .color(k.c.text_base)
                    .label("Pairing code")
                    .selectable(true),
            );
        } else {
            out = out.child(parts::body(
                k,
                "This app cannot draw the QR code yet. Enter the spare number below to get a pairing code.",
            ));
        }
        out = out.child(note(
            k,
            "On the spare phone: WhatsApp > Linked devices > Link a device. Choose \"Link with phone number instead\" and type the pairing code.",
        ));
    }
    if enabled && state != "linked" {
        out = out
            .child(parts::input(
                k,
                "wa-phone",
                "Spare number for a pairing code",
                &card.phone,
                "+000 000 000 000",
                |a| &mut a.ui.integrations.whatsapp.phone,
            ))
            .child(parts::actions(vec![styled(
                k,
                "wa-pair",
                if state == "pairing" {
                    "Restart linking"
                } else {
                    "Link a number"
                },
                ButtonVariant::Submit,
                card.busy,
                pair,
            )]));
    }
    out = out
        .child(widgets::section_title(k, "Allowed chats"))
        .child(note(k, "Only these numbers can talk to your WhatsApp bot."));
    let list = card.status.as_ref().map(allowlist).unwrap_or_default();
    if card.bulk {
        let area = rune_kit::TextArea::new(&card.chats)
            .label("Allowed chats, one per line")
            .width(None)
            .auto_grow(3, 8)
            .on_edit(|a: &mut App| &mut a.ui.integrations.whatsapp.chats)
            .build(k);
        out = out.child(area).child(parts::actions(vec![
            styled(
                k,
                "wa-save-chats",
                "Save allowed chats",
                ButtonVariant::Neutral,
                card.busy,
                |a, tx| {
                    let list = parse_chats(&a.ui.integrations.whatsapp.chats.text);
                    save_chats(a, tx, list);
                },
            ),
            parts::ghost(k, "wa-chip-view", "Chip view", |a, _| {
                a.ui.integrations.whatsapp.bulk = false;
            }),
        ]));
    } else {
        if list.is_empty() {
            out = out.child(note(k, "No chats allowed yet. Add a phone number below."));
        }
        for (i, number) in list.iter().enumerate() {
            let mut rest = list.clone();
            rest.remove(i);
            out = out.child(
                row()
                    .key(format!("chat-{number}"))
                    .w_full()
                    .min_h(36.0)
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(number.clone())
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(parts::ghost(
                        k,
                        &format!("wa-remove-{i}"),
                        "Remove",
                        move |a, tx| save_chats(a, tx, rest.clone()),
                    )),
            );
        }
        let input = TextInput::new(&card.new_chat)
            .label("Add allowed phone number")
            .placeholder("Add phone number, e.g. +000 000 000 000")
            .width(None)
            .on_edit(|a: &mut App| &mut a.ui.integrations.whatsapp.new_chat)
            .on_submit(add_chat)
            .build(k);
        out = out.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(col().key("wa-new-chat").grow(1.0).min_w(0.0).child(input))
                .child(styled(
                    k,
                    "wa-add",
                    "Add",
                    ButtonVariant::Neutral,
                    card.status.is_none() || card.busy || card.new_chat.text.trim().is_empty(),
                    add_chat,
                )),
        );
        out = out.child(parts::actions(vec![parts::ghost(
            k,
            "wa-bulk",
            "Bulk edit",
            |a, _| {
                let card = &mut a.ui.integrations.whatsapp;
                let list = card.status.as_ref().map(allowlist).unwrap_or_default();
                card.chats = TextEdit::new(list.join("\n"));
                card.bulk = true;
            },
        )]));
    }
    if state != "signed_out" {
        out = out.child(parts::actions(vec![styled(
            k,
            "wa-sign-out",
            "Sign out",
            ButtonVariant::Danger,
            card.busy,
            |a, _| a.ui.integrations.confirm = Some(Confirm::WhatsApp),
        )]));
    }
    if state == "linked" {
        out = out.child(note(k, risk));
    }
    out
}

pub fn telegram(s: &App, k: &Kit) -> El {
    let ui = &s.session.telegram;
    let mut head = col()
        .w_full()
        .gap(4.0)
        .child(widgets::section_title(k, "Telegram"))
        .child(note(
            k,
            "Link Telegram to chat with your bots from your phone using the same memory and approvals.",
        ));
    if !ui.loaded && !ui.loading && s.session.credentials.is_some() {
        head = head.on_mount(|a: &mut App, _: &mut Tx| a.session.refresh_telegram());
    }
    let mut out = col().w_full().gap(8.0).child(head);
    if let Some(error) = &ui.error {
        out = out.child(parts::error(k, error));
    }
    let mut buttons = Vec::new();
    match &ui.status {
        Some(status) => {
            let mut chips = row()
                .gap(8.0)
                .items_center()
                .child(chip(
                    k,
                    if status.enabled {
                        Tone::Ok
                    } else {
                        Tone::Muted
                    },
                    if status.enabled {
                        "Telegram on"
                    } else {
                        "Telegram off"
                    },
                ))
                .child(chip(
                    k,
                    if status.linked { Tone::Ok } else { Tone::Muted },
                    if status.linked {
                        "Linked"
                    } else {
                        "Not linked"
                    },
                ));
            if let Some(chat) = status.chat_label() {
                chips = chips.child(note(k, &chat));
            }
            if let Some(since) = &status.linked_at {
                let since: String = since.chars().take(16).collect();
                chips = chips.child(note(k, &format!("since {}", since.replace('T', " "))));
            }
            out = out.child(chips);
            if !status.enabled {
                out = out.child(note(
                    k,
                    "Telegram is turned off on the server. Ask your admin to turn it on.",
                ));
            }
            if status.linked {
                buttons.push(parts::ghost(k, "tg-unlink", "Unlink Telegram", |a, _| {
                    a.session.request_unlink_telegram();
                }));
            } else if status.enabled {
                buttons.push(styled(
                    k,
                    "tg-link",
                    if ui.linking {
                        "Requesting code…"
                    } else {
                        "Link Telegram"
                    },
                    ButtonVariant::Neutral,
                    ui.linking || ui.loading,
                    |a, _| a.session.link_telegram(),
                ));
            }
        }
        None if ui.loading || !ui.loaded => {
            out = out.child(note(k, "Reading Telegram status…"));
        }
        None => {
            out = out.child(note(k, "Telegram status is unavailable."));
        }
    }
    if let Some(link) = &ui.link {
        let command = link.command();
        out = out
            .child(note(k, "Send this command to the SeraBot bot"))
            .child(
                text(command.clone())
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .selectable(true),
            );
        buttons.push(parts::button(
            k,
            "tg-copy",
            "Copy",
            move |_, tx: &mut Tx| {
                tx.copy(command.clone());
            },
        ));
    }
    buttons.push(parts::ghost(k, "tg-refresh", "Refresh status", |a, _| {
        a.session.refresh_telegram();
    }));
    out.child(parts::actions(buttons))
}

pub fn google_connect(k: &Kit) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Connect Google"))
        .child(note(
            k,
            "Google and YouTube do not allow sign-in in the server browser. Connect your account to let bots read Drive, Calendar and Gmail (read-only).",
        ))
        .child(parts::actions(vec![
            parts::button(k, "google-drive", "Connect Google Drive", |a, _| {
                a.session.open_google_connector("google_drive");
            }),
            parts::button(k, "google-calendar", "Calendar", |a, _| {
                a.session.open_google_connector("google_calendar");
            }),
            parts::button(k, "google-gmail", "Gmail", |a, _| {
                a.session.open_google_connector("gmail");
            }),
        ]))
}

fn load_social(app: &mut App, tx: &mut Tx) {
    remote::run(
        app,
        tx,
        inbox,
        |c| {
            remote::client(&c)?
                .browser_social_status()
                .map_err(|e| e.to_string())
        },
        |a, _, result| a.ui.integrations.social.status = Some(result),
    );
}

fn open_site(app: &mut App, tx: &mut Tx, target: String) {
    let social = &mut app.ui.integrations.social;
    if social.busy {
        return;
    }
    social.busy = true;
    social.error = None;
    social.notice = None;
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            remote::client(&c)?
                .browser_social_open(&target)
                .map_err(|e| e.to_string())
        },
        |a, _, result| {
            a.ui.integrations.social.busy = false;
            match result {
                Ok(reply) => {
                    let session_id = reply
                        .get("session_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("social")
                        .to_owned();
                    a.session.open_section(Section::Browser);
                    a.session.panel.focus_session(&session_id);
                }
                Err(error) => a.ui.integrations.social.error = Some(error),
            }
        },
    );
}

fn assign_marketer(app: &mut App, tx: &mut Tx) {
    let social = &mut app.ui.integrations.social;
    if social.busy {
        return;
    }
    social.busy = true;
    social.error = None;
    remote::run(
        app,
        tx,
        inbox,
        |c| {
            let client = remote::client(&c)?;
            client
                .update_bot(
                    "marketer",
                    &serabot_desktop::BotSettingsUpdate {
                        browser_profile: Some(Some("social".to_owned())),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
            client.browser_social_status().map_err(|e| e.to_string())
        },
        |a, _, result| {
            let social = &mut a.ui.integrations.social;
            social.busy = false;
            match result {
                Ok(status) => {
                    social.status = Some(Ok(status));
                    social.notice =
                        Some("Assigned marketer to the social browser profile.".to_owned());
                }
                Err(error) => social.error = Some(error),
            }
        },
    );
}

pub fn social(s: &App, k: &Kit) -> El {
    let social = &s.ui.integrations.social;
    let status = social.status.as_ref().and_then(|r| r.as_ref().ok());
    let (tone, label) = match status {
        _ if social.status.is_none() => (Tone::Muted, "Checking…"),
        Some(st) if st.session_active => (Tone::Ok, "Active"),
        Some(st) if st.profile_exists => (Tone::Ok, "Ready"),
        _ => (Tone::Muted, "Not set up"),
    };
    let mut head = col()
        .w_full()
        .gap(4.0)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(widgets::section_title(k, "Social accounts"))
                .child(chip(k, tone, label)),
        )
        .child(note(
            k,
            "Sign in once yourself in SeraBot's persistent social browser profile. Your marketer bot reuses that real session and always asks before publishing.",
        ));
    if social.status.is_none() && s.session.credentials.is_some() {
        head = head.on_mount(load_social);
    }
    let mut out = col().w_full().gap(8.0).child(head);
    if let Some(Err(error)) = &social.status {
        out = out
            .child(parts::error(k, error))
            .child(parts::actions(vec![parts::ghost(
                k,
                "social-retry",
                "Try again",
                load_social,
            )]));
    }
    if let Some(error) = &social.error {
        out = out.child(parts::error(k, error));
    }
    if let Some(notice) = &social.notice {
        out = out.child(note(k, notice));
    }
    let platforms = social_platforms(status.map_or(&[][..], |s| s.platforms.as_slice()));
    for platform in platforms {
        let state = SocialState::of(&platform);
        let tone = match state {
            SocialState::SignedIn => Tone::Ok,
            SocialState::NeedsYou | SocialState::Refused => Tone::Warn,
            SocialState::Unknown => Tone::Muted,
        };
        let mut detail = platform.domain.clone();
        if let Some(message) = &platform.message {
            detail = format!(
                "{detail} · {}",
                message.chars().take(240).collect::<String>()
            );
        }
        if let Some(checked) = &platform.checked_at {
            let checked: String = checked.chars().take(16).collect();
            detail = format!("{detail} · Checked {}", checked.replace('T', " "));
        }
        let target = platform.id.clone();
        out = out.child(
            row()
                .key(format!("site-{}", platform.id))
                .w_full()
                .min_h(44.0)
                .gap(12.0)
                .items_center()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(platform.name.clone())
                                .font(k.ty.ui)
                                .color(k.c.text_base),
                        )
                        .child(note(k, &detail)),
                )
                .child(chip(k, tone, state.label()))
                .child(styled(
                    k,
                    &format!("open-{}", platform.id),
                    state.action(),
                    ButtonVariant::Neutral,
                    social.busy,
                    move |a, tx| open_site(a, tx, target.clone()),
                )),
        );
    }
    let assigned = status.is_some_and(|s| s.assigned_bots.iter().any(|b| b == "marketer"));
    out.child(if assigned {
        row().child(chip(k, Tone::Ok, "Assigned to social"))
    } else {
        parts::actions(vec![styled(
            k,
            "assign-marketer",
            "Assign marketer to social profile",
            ButtonVariant::Ghost,
            social.busy,
            assign_marketer,
        )])
    })
}
