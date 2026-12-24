//! The Bots tab: every shipped bot, with add, switch and remove.

use rune::{El, col, row, text};
use rune_kit::{ButtonVariant, Kit};
use serabot_desktop::can_remove_bot;
use serabot_desktop::state::{meet_order, shipped_label};
use serabot_desktop::theme::Tone;

use super::Confirm;
use super::parts::{self, chip, note, styled};
use crate::app::{App, icons, widgets};

pub fn tab(s: &App, k: &Kit) -> Vec<El> {
    let state = &s.session.state;
    let needle = s.ui.integrations.search.text.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    if let Some(error) = &state.shipped_error {
        out.push(widgets::failed(k, error, |a| a.session.open_meet_team()));
    }
    if !state.shipped_loaded {
        out.push(note(k, "Loading the team…"));
        return out;
    }
    let total = state.shipped_bots.len();
    let installed = state.shipped_bots.iter().filter(|b| b.installed).count();
    if total == 0 {
        out.push(widgets::empty(
            k,
            &icons::ROBOT,
            "No shipped bots",
            "This server has no shipped bots to add.",
            None,
        ));
        return out;
    }
    out.push(note(
        k,
        &format!("{installed} of {total} bots are on your team."),
    ));
    let busy = s.session.bot_settings.lifecycle_busy;
    let adding = state.shipped_installing.as_deref();
    let shown: Vec<_> = meet_order(&state.shipped_bots)
        .into_iter()
        .filter(|bot| {
            needle.is_empty()
                || shipped_label(bot).to_ascii_lowercase().contains(&needle)
                || bot.role.to_ascii_lowercase().contains(&needle)
                || bot
                    .description
                    .as_deref()
                    .is_some_and(|d| d.to_ascii_lowercase().contains(&needle))
        })
        .collect();
    if shown.is_empty() {
        out.push(note(k, "No shipped bots match that search."));
    }
    for bot in shown {
        let id = bot.id.clone();
        let removable = can_remove_bot(&bot.id, &bot.role);
        let mut buttons = Vec::new();
        let status = if !bot.installed {
            let send = id.clone();
            buttons.push(styled(
                k,
                &format!("add-{id}"),
                if adding == Some(id.as_str()) {
                    "Adding…"
                } else {
                    "Add to my team"
                },
                ButtonVariant::Neutral,
                adding.is_some(),
                move |a, _| a.session.install_shipped_bot(send.clone()),
            ));
            (
                Tone::Muted,
                if bot.catalog_only { "New" } else { "Not added" },
            )
        } else {
            let open = id.clone();
            buttons.push(parts::ghost(
                k,
                &format!("chat-{id}"),
                "Chat",
                move |a, _| {
                    a.session.open_bot_chat(open.clone());
                },
            ));
            if removable {
                let (toggle, enabled) = (id.clone(), bot.enabled);
                buttons.push(styled(
                    k,
                    &format!("switch-{id}"),
                    if enabled { "Disable" } else { "Enable" },
                    ButtonVariant::Ghost,
                    busy,
                    move |a, _| a.session.set_bot_enabled(toggle.clone(), !enabled),
                ));
                let ask = Confirm::RemoveBot(id.clone());
                buttons.push(styled(
                    k,
                    &format!("remove-{id}"),
                    "Remove",
                    ButtonVariant::Ghost,
                    busy,
                    move |a, _| a.ui.integrations.confirm = Some(ask.clone()),
                ));
            }
            match (removable, bot.enabled) {
                (false, _) => (Tone::Ok, "Required"),
                (true, true) => (Tone::Ok, "Enabled"),
                (true, false) => (Tone::Muted, "Disabled"),
            }
        };
        let mut about = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                text(shipped_label(bot))
                    .font(k.ty.body_medium)
                    .color(k.c.text_base)
                    .truncate(),
            )
            .child(note(k, &bot.role));
        if let Some(description) = bot.description.as_deref().filter(|d| !d.is_empty()) {
            about = about.child(note(k, description));
        }
        out.push(
            col()
                .key(format!("bot-{}", bot.id))
                .w_full()
                .gap(8.0)
                .py(8.0)
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_center()
                        .child(about)
                        .child(chip(k, status.0, status.1)),
                )
                .child(parts::actions(buttons)),
        );
    }
    out
}
