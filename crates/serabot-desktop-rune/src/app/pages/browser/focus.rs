//! One browser up close: tabs, address bar, the live page and who drives it.

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Badge, Button, ButtonVariant, IconButton, Kit, Select, Skeleton, TextInput};
use serabot_desktop::panel::{host_label, idle_label, idle_timeout_label};
use serabot_desktop::session::Section;
use serabot_desktop::{
    BrowserController, BrowserHistory, BrowserSessionInfo, BrowserTab, MAX_BROWSER_TABS,
    SigninBlocked,
};

use super::live;
use crate::app::{App, icons, widgets};

/// Where the sign-in banner's button leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerAction {
    /// The person can finish this sign-in in the browser.
    TakeControl,
    /// Google refuses this browser: its connector is the supported route.
    ConnectGoogle,
    Integrations,
}

pub fn banner_action(block: &SigninBlocked) -> BannerAction {
    if matches!(block.provider.as_str(), "google" | "youtube") {
        BannerAction::ConnectGoogle
    } else if block.kind.as_deref() == Some("needs_you") {
        BannerAction::TakeControl
    } else {
        BannerAction::Integrations
    }
}

/// A short label for a tab: its title, else its host, else "New tab".
pub fn tab_label(tab: &BrowserTab) -> String {
    let title = tab.title.trim();
    if !title.is_empty() {
        return title.chars().take(28).collect();
    }
    match host_label(Some(tab.url.as_str())) {
        host if !host.is_empty() && !tab.url.is_empty() => host.chars().take(28).collect(),
        _ => "New tab".to_owned(),
    }
}

fn leave(s: &mut App) {
    s.ui.browser.confirm_end = false;
    s.ui.browser.new_tab = false;
    s.ui.browser.full_window = false;
    s.session.panel.clear_focus();
}

/// Enter in the address bar: the next tab's address, else where this one goes.
fn go(s: &mut App) {
    let draft = s.ui.browser.address.text.clone();
    if s.ui.browser.new_tab {
        if s.session.panel.open_tab(&draft) {
            s.ui.browser.new_tab = false;
            s.ui.browser.address_dirty = false;
        } else {
            s.session.panel.browser_error = Some("Enter a web address.".into());
        }
    } else if s.session.panel.navigate_omnibox(&draft) {
        s.ui.browser.address_dirty = false;
    }
}

fn header(s: &App, k: &Kit, info: &BrowserSessionInfo, layer: &mut Vec<El>) -> El {
    let panel = &s.session.panel;
    let pill = if !info.active {
        "Closed"
    } else if info.controller == BrowserController::User {
        "You're driving"
    } else {
        "Bot is driving"
    };
    let mut names: Vec<(String, String)> = panel
        .sessions
        .iter()
        .map(|i| {
            let open = if i.active { " (open)" } else { "" };
            (format!("{}{open}", i.profile_name), i.id.clone())
        })
        .collect();
    names.sort();
    let labels: Vec<String> = names.iter().map(|(n, _)| n.clone()).collect();
    let current = names
        .iter()
        .find(|(_, id)| *id == info.id)
        .map(|(n, _)| n.clone());
    let picker = Select::new("browser-profile", &labels)
        .label("Profile")
        .current(current.as_deref())
        .width(200.0)
        .open(s.ui.browser.menu_open)
        .on_toggle(|s: &mut App| s.ui.browser.menu_open = !s.ui.browser.menu_open)
        .on_close(|s: &mut App| s.ui.browser.menu_open = false)
        .on_choose(move |s: &mut App, chosen, _| {
            s.ui.browser.menu_open = false;
            s.ui.browser.confirm_end = false;
            s.ui.browser.address_dirty = false;
            if let Some((_, id)) = names.iter().find(|(n, _)| n == chosen) {
                s.session.focus_browser(id);
            }
        })
        .build(k, layer);

    let mut facts = Vec::new();
    facts.extend(idle_label(info.idle_secs).filter(|_| info.active));
    facts.extend(panel.idle_timeout_secs.map(idle_timeout_label));
    facts.push(format!("Now: {}", host_label(info.url.as_deref())));
    if let Some(nav) = &info.last_nav_host {
        facts.push(format!("Last nav: {nav}"));
    }
    facts.extend(
        panel
            .signin_helpers
            .iter()
            .map(|h| format!("Sign-in help: {} · {}", h.provider, h.host)),
    );
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(
                    Button::new("All browsers")
                        .icon(&icons::CHEVRON_LEFT)
                        .variant(ButtonVariant::Ghost)
                        .on_press(leave)
                        .build(k),
                )
                .child(picker)
                .child(Badge::new(pill).build(k))
                .child(el().grow(1.0))
                .child(
                    Button::new("Full window")
                        .icon(&icons::MAXIMIZE)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.ui.browser.full_window = true)
                        .build(k),
                ),
        )
        .child(widgets::muted(k, &facts.join(" · ")))
}

fn banner(s: &App, k: &Kit, block: &SigninBlocked) -> El {
    let action = banner_action(block);
    let in_control = s.session.panel.user_in_control();
    let mut line = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.warning.bg)
        .role("alert")
        .child(
            text(block.message.clone())
                .font(k.ty.ui)
                .color(k.c.warning.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    if !(in_control && action == BannerAction::TakeControl) {
        let label = match action {
            BannerAction::TakeControl => "Take control of the page",
            BannerAction::ConnectGoogle => "Connect Google",
            BannerAction::Integrations => "Open Integrations",
        };
        line = line.child(
            Button::new(label)
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut App| match action {
                    BannerAction::TakeControl => s.session.panel.take_over(),
                    BannerAction::ConnectGoogle => {
                        s.session.open_google_connector("google_drive");
                    }
                    BannerAction::Integrations => s.session.open_section(Section::Integrations),
                })
                .build(k),
        );
    }
    line
}

fn tabs(s: &App, k: &Kit, info: &BrowserSessionInfo) -> El {
    let in_control = s.session.panel.user_in_control();
    let only = info.tabs.len() <= 1;
    let mut strip = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .role("tablist")
        .label("Browser tabs");
    for tab in &info.tabs {
        let label = tab_label(tab);
        let switch = tab.id.clone();
        let mut chip = row().key(format!("tab-{}", tab.id)).gap(0.0).child(
            Button::new(label.clone())
                .variant(if tab.active {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .disabled(!info.active)
                .on_press(move |s: &mut App| {
                    s.ui.browser.address_dirty = false;
                    s.session.panel.switch_tab_or_takeover(&switch);
                })
                .build(k)
                .key(format!("switch-{}", tab.id))
                .a11y_selected(tab.active),
        );
        if in_control && !only {
            let close = tab.id.clone();
            chip = chip.child(
                IconButton::new(&icons::X)
                    .label(format!("Close tab {label}"))
                    .on_press(move |s: &mut App| s.session.panel.close_tab(&close))
                    .build(k)
                    .key(format!("close-{}", tab.id)),
            );
        }
        strip = strip.child(chip);
    }
    if info.active {
        let full = info.tabs.len() >= MAX_BROWSER_TABS;
        strip = strip.child(
            IconButton::new(&icons::PLUS)
                .label(if full {
                    "At most 8 tabs; close one first"
                } else {
                    "New tab: type an address"
                })
                .disabled(full)
                .on_press(|s: &mut App| {
                    if !s.session.panel.user_in_control() {
                        s.session.panel.take_over();
                    }
                    s.ui.browser.new_tab = true;
                    s.ui.browser.address_dirty = true;
                    s.ui.browser.address = TextEdit::default();
                })
                .build(k)
                .key("new-tab"),
        );
    }
    strip
}

fn address(s: &App, k: &Kit, info: &BrowserSessionInfo) -> El {
    let state = &s.ui.browser;
    let url = info.url.clone().unwrap_or_default();
    let nav = |glyph, label: &str, action| {
        IconButton::new(glyph)
            .label(label.to_owned())
            .disabled(!info.active)
            .on_press(move |s: &mut App| s.session.panel.history_or_takeover(action))
            .build(k)
    };
    let secure = url.starts_with("https://");
    let shown = url.clone();
    let reset = url.clone();
    let filling = s.session.panel.autofill_busy;
    row()
        .w_full()
        .items_center()
        .gap(4.0)
        // Follow the page's address until the person types over it.
        .child(
            el().key(format!("follow-{}-{url}-{}", info.id, state.address_dirty))
                .on_mount(move |s: &mut App, _: &mut Tx| {
                    if !s.ui.browser.address_dirty {
                        s.ui.browser.address = TextEdit::new(shown.clone());
                    }
                }),
        )
        .child(nav(&icons::CHEVRON_LEFT, "Back", BrowserHistory::Back))
        .child(nav(
            &icons::CHEVRON_RIGHT,
            "Forward",
            BrowserHistory::Forward,
        ))
        .child(nav(&icons::REFRESH, "Reload", BrowserHistory::Reload))
        .child(
            IconButton::new(&icons::GLOBE)
                .label("Home")
                .disabled(!info.active)
                .on_press(|s: &mut App| {
                    s.ui.browser.address_dirty = false;
                    s.session.panel.navigate_omnibox("https://duckduckgo.com");
                })
                .build(k),
        )
        .child(
            rune::icon(if secure { &icons::LOCK } else { &icons::ALERT }, 14.0)
                .color(k.c.text_muted)
                .label(if secure {
                    "Secure HTTPS connection"
                } else {
                    "Not HTTPS"
                }),
        )
        .child(
            TextInput::new(&state.address)
                .label("Address or search")
                .placeholder(if state.new_tab {
                    "New tab: enter URL or search…"
                } else {
                    "Enter URL or search…"
                })
                .on_edit(|s: &mut App| &mut s.ui.browser.address)
                .on_change(|s: &mut App, _| s.ui.browser.address_dirty = true)
                .on_submit(|s: &mut App, _| go(s))
                .on_key(move |s: &mut App, event: &KeyEvent, _| {
                    let esc = event.key == Key::Escape;
                    if esc {
                        s.ui.browser.address = TextEdit::new(reset.clone());
                        s.ui.browser.address_dirty = false;
                        s.ui.browser.new_tab = false;
                        s.session.panel.browser_error = None;
                    }
                    esc
                })
                .build(k)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Go")
                .variant(ButtonVariant::Neutral)
                .disabled(!info.active)
                .on_press(go)
                .build(k),
        )
        .child(
            Button::new(if filling { "Filling…" } else { "Autofill" })
                .icon(&icons::KEY)
                .variant(ButtonVariant::Neutral)
                .help("Type a saved Vault login into this page")
                .disabled(!info.active || filling)
                .on_press(|s: &mut App| s.session.panel.autofill_browser())
                .build(k),
        )
}

fn actions(s: &App, k: &Kit, info: &BrowserSessionInfo) -> El {
    let panel = &s.session.panel;
    let busy = panel.control_busy || !info.active;
    let drive = if panel.user_in_control() {
        Button::new("Give control back").on_press(|s: &mut App| s.session.panel.hand_back())
    } else {
        Button::new("Take control").on_press(|s: &mut App| s.session.panel.take_over())
    };
    let mut line = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            drive
                .variant(ButtonVariant::Submit)
                .disabled(busy)
                .build(k)
                .key("drive"),
        )
        .child(
            Button::new("Hide")
                .variant(ButtonVariant::Ghost)
                .help("Close this view. The bot keeps working.")
                .on_press(leave)
                .build(k),
        );
    if info.conversation_id.is_some() || info.bot.is_some() {
        line = line.child(
            Button::new("Open conversation")
                .icon(&icons::CHAT)
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.session.open_section(Section::Chat))
                .build(k),
        );
    }
    let driving = match &info.bot {
        Some(bot) => format!(
            "{} is driving this browser",
            s.session.bot_display_name(bot)
        ),
        None => "No bot has used this browser yet".to_owned(),
    };
    line = line
        .child(widgets::muted(k, &driving))
        .child(el().grow(1.0));
    if s.ui.browser.confirm_end {
        line.child(
            text("End this browser?")
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(
            Button::new("End session")
                .variant(ButtonVariant::Danger)
                .on_press(|s: &mut App| {
                    s.ui.browser.confirm_end = false;
                    s.session.panel.close_browser();
                })
                .build(k)
                .key("confirm-end"),
        )
        .child(
            Button::new("Keep it")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.browser.confirm_end = false)
                .build(k),
        )
    } else {
        line.child(
            Button::new("End session")
                .variant(ButtonVariant::Ghost)
                .disabled(!info.active)
                .on_press(|s: &mut App| s.ui.browser.confirm_end = true)
                .build(k)
                .key("end"),
        )
    }
}

pub fn view(s: &App, k: &Kit, info: &BrowserSessionInfo, layer: &mut Vec<El>) -> El {
    let panel = &s.session.panel;
    let full = s.ui.browser.full_window;
    let mut body = col()
        .w_full()
        .h_full()
        .gap(8.0)
        .padding(if full { 8.0 } else { 16.0 });
    if full {
        body = body.child(
            row().child(
                Button::new("Exit full window")
                    .icon(&icons::MINIMIZE)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.browser.full_window = false)
                    .build(k),
            ),
        );
    } else {
        body = body.child(header(s, k, info, layer));
        if let Some(block) = &info.signin_blocked {
            body = body.child(banner(s, k, block));
        }
        body = body.child(tabs(s, k, info)).child(address(s, k, info));
    }
    body = if info.active && panel.has_picture(&info.id) {
        body.child(live::view(s, k, info))
    } else if info.active {
        body.child(
            Skeleton::new()
                .build(k)
                .key("live-skeleton")
                .w_full()
                .grow(1.0),
        )
    } else {
        body.child(widgets::empty(
            k,
            &icons::GLOBE,
            "This browser is closed",
            "Go back to see the ones that are still open.",
            None,
        ))
        .child(el().grow(1.0))
    };
    if let Some(feedback) = &panel.autofill_feedback {
        body = body.child(widgets::muted(k, feedback).role("status"));
    }
    if let Some(error) = &panel.browser_error {
        body = body.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    }
    body.child(actions(s, k, info))
        // Escape leaves the full window, unless the page took the key.
        .on_key(|s: &mut App, event: &KeyEvent, _| {
            let leave = event.key == Key::Escape && s.ui.browser.full_window;
            if leave {
                s.ui.browser.full_window = false;
            }
            leave
        })
}
