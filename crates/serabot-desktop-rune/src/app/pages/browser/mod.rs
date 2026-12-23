//! The bots' browsers: the grid of what is open, profiles, and one browser up
//! close with its live page.

mod focus;
mod live;
mod scenes;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};

use rune::{Cx, El, SurfaceFit, TextEdit, Tx, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Kit, Skeleton, TextInput};
use serabot_desktop::panel::{
    host_label, idle_label, idle_timeout_label, profile_users, tab_count_label,
};
use serabot_desktop::{
    BrowserController, BrowserProfile, BrowserSessionInfo, MAX_BROWSER_PROFILES,
};

use super::logs::wake_in;
use crate::app::{App, icons, widgets};

pub use scenes::SCENES;

/// A file picked for a page, `None` inside when the dialog was dismissed.
type Chosen = Arc<Mutex<Option<Option<(String, Vec<u8>)>>>>;

#[derive(Default)]
pub struct State {
    pub filter: TextEdit,
    pub address: TextEdit,
    /// The address field holds typing the page address must not overwrite.
    pub address_dirty: bool,
    /// "+" was pressed: the next address opens in a new tab.
    pub new_tab: bool,
    pub full_window: bool,
    pub confirm_end: bool,
    pub menu_open: bool,
    pub new_profile: TextEdit,
    /// The profile being renamed, with its draft.
    pub rename: Option<(String, TextEdit)>,
    pub delete_profile: Option<String>,
    /// The page clipboard already put on this computer.
    pub copied: u64,
    pub choosing: bool,
    pub chosen: Chosen,
    pub live: live::Live,
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    let panel = &s.session.panel;
    let focused = panel
        .focus
        .as_deref()
        .and_then(|id| panel.session(id))
        .cloned();
    wake_in(
        cx,
        if panel.streaming.is_some() || panel.control_busy {
            80
        } else {
            500
        },
    );
    let body = match focused {
        Some(info) => focus::view(s, k, &info, _layer),
        None => grid(s, k),
    };
    let mut root = col().w_full().h_full().child(body);
    // Text copied from a page goes on this computer's clipboard, once.
    if let Some((counter, copied)) = panel.clipboard.clone()
        && counter != s.ui.browser.copied
    {
        root = root.child(
            el().key(format!("page-copy-{counter}"))
                .on_mount(move |s: &mut App, tx: &mut Tx| {
                    s.ui.browser.copied = counter;
                    tx.copy(copied.clone());
                }),
        );
    }
    if s.ui.browser.choosing {
        let ready = s.ui.browser.chosen.lock().is_ok_and(|c| c.is_some());
        root = root.child(
            el().key(format!("page-file-{ready}"))
                .on_mount(|s: &mut App, _: &mut Tx| live::chosen_file(s)),
        );
    }
    root.on_window_focus(|s: &mut App, focused, _| s.session.panel.set_focused(focused))
}

fn matches(info: &BrowserSessionInfo, query: &str) -> bool {
    query.is_empty()
        || [
            Some(info.profile_name.as_str()),
            info.url.as_deref(),
            info.title.as_deref(),
            info.bot.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|field| field.to_lowercase().contains(query))
}

fn notice(k: &Kit, value: &str, danger: bool) -> El {
    text(value.to_owned())
        .font(k.ty.ui)
        .color(if danger {
            k.c.danger.fg
        } else {
            k.c.text_muted
        })
        .role(if danger { "alert" } else { "status" })
        .wrap()
}

fn grid(s: &App, k: &Kit) -> El {
    let panel = &s.session.panel;
    let query = s.ui.browser.filter.text.trim().to_lowercase();
    let active = panel.active_sessions();
    let idle: Vec<_> = panel.sessions.iter().filter(|i| !i.active).collect();
    let mut blocks = Vec::new();

    let mut facts = Vec::new();
    if let Some(secs) = panel.idle_timeout_secs {
        facts.push(idle_timeout_label(secs));
    }
    facts.extend(
        panel
            .signin_helpers
            .iter()
            .map(|h| format!("Sign-in help: {} · {}", h.provider, h.host)),
    );
    if !facts.is_empty() {
        blocks.push(widgets::muted(k, &facts.join("   ")));
    }
    if let Some(error) = &panel.browser_error {
        blocks.push(notice(k, error, true));
    }
    if panel.sessions_loaded && active.len() + idle.len() > 1 {
        blocks.push(
            TextInput::new(&s.ui.browser.filter)
                .label("Filter browsers")
                .placeholder("Filter by profile, page or bot")
                .on_edit(|s: &mut App| &mut s.ui.browser.filter)
                .clear_button()
                .build(k)
                .w_full(),
        );
    }
    if !panel.sessions_loaded {
        blocks.extend((0..2).map(|i| {
            Skeleton::new()
                .build(k)
                .key(format!("browser-skeleton-{i}"))
                .h(120.0)
                .w_full()
        }));
    } else if active.is_empty() {
        blocks.push(widgets::empty(
            k,
            &icons::GLOBE,
            "No browser is running.",
            "Open one from the list below, or ask a bot to open a website.",
            None,
        ));
    } else {
        let shown: Vec<_> = active.iter().filter(|i| matches(i, &query)).collect();
        if shown.is_empty() {
            blocks.push(widgets::muted(
                k,
                &format!("No running browsers match \"{query}\"."),
            ));
        } else {
            let mut cards = row().w_full().flex_wrap().gap(12.0);
            for info in shown {
                cards = cards.child(card(s, k, info));
            }
            blocks.push(cards);
        }
    }

    let ready: Vec<_> = idle.iter().filter(|i| matches(i, &query)).collect();
    if !ready.is_empty() {
        let mut block = col()
            .w_full()
            .gap(8.0)
            .child(widgets::section_title(k, "Ready to open"))
            .child(widgets::muted(
                k,
                "Opening a browser starts it here. A bot can also start one when it needs it.",
            ));
        for info in ready {
            let id = info.id.clone();
            block = block.child(
                row()
                    .key(format!("idle-{}", info.id))
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .min_h(36.0)
                    .child(
                        text(info.profile_name.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(widgets::muted(k, "Not running"))
                    .child(
                        Button::new("Open browser")
                            .variant(ButtonVariant::Neutral)
                            .on_press(move |s: &mut App| s.session.panel.open_browser(&id))
                            .build(k)
                            .key(format!("open-{}", info.id)),
                    ),
            );
        }
        blocks.push(block);
    }
    blocks.push(profiles(s, k));
    widgets::page(
        k,
        "Browser",
        "Websites your bots have open. Watch them, step in, or close them.",
        blocks,
    )
}

fn card(s: &App, k: &Kit, info: &BrowserSessionInfo) -> El {
    let id = info.id.clone();
    let driver = if info.controller == BrowserController::User {
        "You're driving"
    } else {
        "Bot is driving"
    };
    let host = host_label(info.url.as_deref());
    let mut facts = vec![tab_count_label(info.tabs.len())];
    facts.extend(idle_label(info.idle_secs));
    if let Some(nav) = &info.last_nav_host {
        facts.push(format!("Last nav {nav}"));
    }
    if let Some(bot) = &info.bot {
        facts.push(s.session.bot_display_name(bot));
    }
    let mut thumb = col()
        .w_full()
        .h(140.0)
        .items_center()
        .justify_center()
        .radius(k.radius.md)
        .fill(k.c.layer_02);
    thumb = match live::picture(s, &info.id).filter(|(image, ..)| image.is_ready()) {
        Some((image, ..)) => thumb.pixels_fit(image.pixels(), SurfaceFit::Fit),
        None => thumb.child(widgets::muted(k, "Waiting for a picture")),
    };
    let mut card = col()
        .key(format!("card-{}", info.id))
        .w(260.0)
        .gap(6.0)
        .padding(8.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .hover_fill(k.c.hover)
        .focusable(true)
        .role("button")
        .label(format!(
            "Watch {}: {driver}, {host}",
            info.profile_name
        ))
        .on_press(move |s: &mut App| {
            s.ui.browser.confirm_end = false;
            s.ui.browser.new_tab = false;
            s.ui.browser.address_dirty = false;
            s.session.focus_browser(&id);
        })
        .child(thumb)
        .child(
            text(info.profile_name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(row().gap(6.0).child(Badge::new(driver).build(k)))
        .child(
            text(host)
                .font(k.ty.small)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(
            text(facts.join(" · "))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        );
    if let Some(blocked) = &info.signin_blocked {
        let flag = if blocked.kind.as_deref() == Some("needs_you") {
            "Sign-in needs you"
        } else {
            "Sign-in refused"
        };
        card = card.child(
            row().child(Badge::new(flag).variant(BadgeVariant::Warning).build(k)),
        );
    }
    card
}

fn profiles(s: &App, k: &Kit) -> El {
    let panel = &s.session.panel;
    let mut block = col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Profiles"))
        .child(widgets::muted(
            k,
            "A profile keeps its own logins and cookies. Give a bot its own profile in its settings.",
        ));
    if let Some(error) = &panel.profiles_error {
        block = block.child(notice(k, error, true));
    }
    if let Some(done) = &panel.profiles_notice {
        block = block.child(notice(k, done, false));
    }
    if !panel.profiles_loaded {
        return block.child(
            Skeleton::new()
                .build(k)
                .key("profiles-skeleton")
                .h(36.0)
                .w_full(),
        );
    }
    if panel.profiles.is_empty() {
        block = block.child(widgets::muted(k, "No profiles yet."));
    }
    for profile in &panel.profiles {
        block = block.child(profile_row(s, k, profile));
    }
    let full = panel.profiles.len() >= MAX_BROWSER_PROFILES;
    let empty = s.ui.browser.new_profile.text.trim().is_empty();
    block = block.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                TextInput::new(&s.ui.browser.new_profile)
                    .label("New profile name")
                    .placeholder("New profile name, like Work")
                    .on_edit(|s: &mut App| &mut s.ui.browser.new_profile)
                    .on_submit(|s: &mut App, _| create(s))
                    .build(k)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Add profile")
                    .variant(ButtonVariant::Neutral)
                    .disabled(panel.profiles_busy || empty || full)
                    .on_press(create)
                    .build(k),
            ),
    );
    if full {
        block = block.child(widgets::muted(
            k,
            &format!(
                "That's the most profiles you can have ({MAX_BROWSER_PROFILES}). Delete one to add another."
            ),
        ));
    }
    block
}

fn create(s: &mut App) {
    let name = s.ui.browser.new_profile.text.trim().to_owned();
    let panel = &mut s.session.panel;
    if name.is_empty() || panel.profiles_busy || panel.profiles.len() >= MAX_BROWSER_PROFILES {
        return;
    }
    panel.create_profile(&name);
    if panel.profiles_error.is_none() {
        s.ui.browser.new_profile = TextEdit::default();
    }
}

fn rename(s: &mut App) {
    if s.session.panel.profiles_busy {
        return;
    }
    if let Some((id, draft)) = s.ui.browser.rename.take() {
        s.session.panel.rename_profile(&id, draft.text.trim());
    }
}

fn profile_row(s: &App, k: &Kit, profile: &BrowserProfile) -> El {
    let busy = s.session.panel.profiles_busy;
    let id = profile.id.clone();
    let line = row()
        .key(format!("profile-{id}"))
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .min_h(36.0);
    if let Some((_, draft)) = s.ui.browser.rename.as_ref().filter(|(r, _)| *r == id) {
        return line
            .child(
                TextInput::new(draft)
                    .label("Profile name")
                    .on_edit(|s: &mut App| {
                        &mut s
                            .ui
                            .browser
                            .rename
                            .get_or_insert_with(Default::default)
                            .1
                    })
                    .on_submit(|s: &mut App, _| rename(s))
                    .on_key(|s: &mut App, event, _| {
                        let esc = event.key == rune::Key::Escape;
                        if esc {
                            s.ui.browser.rename = None;
                        }
                        esc
                    })
                    .build(k)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Save name")
                    .variant(ButtonVariant::Neutral)
                    .disabled(busy)
                    .on_press(rename)
                    .build(k),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.browser.rename = None)
                    .build(k),
            );
    }
    let used = profile_users(profile);
    let used = if used.is_empty() {
        "No bots use it yet.".to_owned()
    } else {
        let names: Vec<String> = used.iter().map(|b| s.session.bot_display_name(b)).collect();
        format!("Used by {}", names.join(", "))
    };
    let mut line = line.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(
                        text(profile.name.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .truncate(),
                    )
                    .child(if profile.is_default {
                        Badge::new("Default").build(k)
                    } else {
                        el()
                    }),
            )
            .child(widgets::muted(k, &used)),
    );
    if s.ui.browser.delete_profile.as_deref() == Some(id.as_str()) {
        let remove = id.clone();
        return line
            .child(
                text(format!("Delete {}? Its logins go too.", profile.name))
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .wrap(),
            )
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Danger)
                    .disabled(busy)
                    .on_press(move |s: &mut App| {
                        s.ui.browser.delete_profile = None;
                        s.session.panel.delete_profile(&remove);
                    })
                    .build(k)
                    .key(format!("confirm-delete-{id}")),
            )
            .child(
                Button::new("Keep")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.browser.delete_profile = None)
                    .build(k)
                    .key(format!("keep-{id}")),
            );
    }
    let (edit, name) = (id.clone(), profile.name.clone());
    line = line.child(
        Button::new("Rename")
            .variant(ButtonVariant::Ghost)
            .disabled(busy)
            .on_press(move |s: &mut App| {
                s.ui.browser.rename = Some((edit.clone(), TextEdit::new(name.clone())));
            })
            .build(k)
            .key(format!("rename-{id}")),
    );
    if !profile.is_default {
        let ask = id.clone();
        line = line.child(
            Button::new("Delete")
                .variant(ButtonVariant::Ghost)
                .disabled(busy)
                .on_press(move |s: &mut App| s.ui.browser.delete_profile = Some(ask.clone()))
                .build(k)
                .key(format!("delete-{id}")),
        );
    }
    line
}
