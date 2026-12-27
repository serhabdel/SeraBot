//! The chat sidebar: search, new chat, bots grouped by pin and recency, each
//! bot's chats, sections, groups, other chats and archived chats.

use std::time::Instant;

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, IconButton, IconButtonVariant, Kit, Menu, MenuItem, ScrollBar as _,
    Skeleton, TextInput,
};
use serabot_desktop::bot_chats;
use serabot_desktop::bot_groups::{self, BotKey};
use serabot_desktop::chat_feed::{rolled_up_unread, unread_badge, unread_label};
use serabot_desktop::row_menu::{self, RowAction, RowKind};
use serabot_desktop::session::ToastTone;
use serabot_desktop::{BotSummary, ConversationSummary};

use super::{dialogs, now_secs, open_settings, today};
use crate::app::{App, avatars, icons, widgets};

/// One row of the sidebar.
struct Item {
    /// Unique within the list; also what the menu and rename state point at.
    key: String,
    title: String,
    subtitle: String,
    unread: i64,
    active: bool,
    depth: u8,
    /// The conversation a rename or archive acts on.
    conversation: Option<String>,
    menu: Option<(RowKind, String)>,
    open: Open,
    /// The bot a "New chat" button belongs to.
    new_chat: Option<(String, bool)>,
}

#[derive(Clone)]
enum Open {
    Bot(String),
    Conversation(String),
    Nothing,
}

fn open(app: &mut App, what: &Open) {
    app.ui.bots.manage = false;
    match what {
        Open::Bot(id) => app.session.open_bot_chat(id.clone()),
        Open::Conversation(id) => app.session.open_conversation(id.clone()),
        Open::Nothing => {}
    }
}

fn run_action(app: &mut App, action: RowAction, id: &str, conversation: Option<&str>, title: &str) {
    app.ui.bots.menu = None;
    let id = id.to_owned();
    match action {
        RowAction::FinishSetup => app.session.open_onboarding(id),
        RowAction::Settings => open_settings(app, id),
        RowAction::Pin | RowAction::Unpin => app.session.toggle_pin(id),
        RowAction::SwitchOn => app.session.set_bot_enabled(id, true),
        RowAction::SwitchOff => app.session.set_bot_enabled(id, false),
        RowAction::DeleteBot => app.session.ask_delete_bot(id),
        RowAction::Rename => {
            if let Some(chat) = conversation {
                app.ui.bots.rename = Some((chat.to_owned(), TextEdit::new(title)));
            }
        }
        RowAction::SetImage => app.session.pick_group_image(id),
        RowAction::Archive => {
            if let Some(chat) = conversation {
                let chat = chat.to_owned();
                let next = (app.session.conversation == chat)
                    .then(|| app.session.conversation_bot(&chat))
                    .flatten();
                app.session.archive_conversation(chat.clone());
                app.ui.bots.undo = Some(chat);
                if let Some(bot) = next {
                    app.session.open_bot_chat(bot);
                }
            }
        }
        RowAction::Unarchive => {
            if let Some(chat) = conversation {
                app.session.unarchive_conversation(chat.to_owned());
                app.session.push_toast(ToastTone::Ok, "Restored.");
            }
        }
    }
}

pub(super) fn finish_rename(app: &mut App) {
    let Some((id, edit)) = app.ui.bots.rename.take() else {
        return;
    };
    let title = edit.text.trim().to_owned();
    if title.is_empty() {
        app.session
            .push_toast(ToastTone::Warn, "A name is required.");
        app.ui.bots.rename = Some((id, edit));
        return;
    }
    app.session.rename_conversation(id, title);
    app.session.push_toast(ToastTone::Ok, "Renamed.");
}

fn avatar(k: &Kit, letter: &str) -> El {
    col()
        .w(28.0)
        .h(28.0)
        .items_center()
        .justify_center()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .child(
            text(letter.to_owned())
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
}

fn badge(k: &Kit, count: i64) -> Option<El> {
    unread_badge(count).map(|shown| {
        el().px(6.0)
            .radius(k.radius.md)
            .fill(k.c.layer_02)
            .label(unread_label(count))
            .child(text(shown).font(k.ty.small_medium).color(k.c.text_accent))
    })
}

fn item_row(app: &App, k: &Kit, item: Item, layer: &mut Vec<El>) -> El {
    if let Some((id, edit)) = app.ui.bots.rename.as_ref()
        && item.conversation.as_deref() == Some(id.as_str())
        && item.menu.is_some()
    {
        return row()
            .key(format!("{}-rename", item.key))
            .w_full()
            .gap(4.0)
            .items_center()
            .child(
                el().grow(1.0).min_w(0.0).child(
                    TextInput::new(edit)
                        .label(format!("Rename {}", item.title))
                        .on_edit(|s: &mut App| &mut s.ui.bots.rename.get_or_insert_default().1)
                        .on_submit(|s: &mut App, _: &mut Tx| finish_rename(s))
                        .on_key(|s: &mut App, event, _: &mut Tx| {
                            let escape = event.key == rune::Key::Escape;
                            if escape {
                                s.ui.bots.rename = None;
                            }
                            escape
                        })
                        .build(k),
                ),
            )
            .child(
                Button::new("Save")
                    .variant(ButtonVariant::Neutral)
                    .on_press(finish_rename)
                    .build(k),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.bots.rename = None)
                    .build(k),
            );
    }
    let what = item.open.clone();
    let letter = item
        .title
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let mut copy = col().grow(1.0).min_w(0.0).child(
        text(item.title.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .truncate(),
    );
    if !item.subtitle.is_empty() {
        copy = copy.child(
            text(item.subtitle.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    }
    let mut press = row()
        .key(item.key.clone())
        .grow(1.0)
        .min_w(0.0)
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .px(6.0)
        .py(4.0)
        .radius(k.radius.md)
        .label(item.title.clone())
        .a11y_selected(item.active)
        .hover_fill(k.c.hover)
        .on_press(move |s: &mut App| open(s, &what));
    if item.depth == 0 {
        press = press.child(match item.conversation.as_deref() {
            Some(id) => avatars::conversation(app, k, id, &letter, 28.0),
            None => avatar(k, &letter),
        });
    }
    press = press.child(copy);
    if let Some(badge) = badge(k, item.unread) {
        press = press.child(badge);
    }
    let mut line = row()
        .w_full()
        .items_center()
        .gap(2.0)
        .pl(f32::from(item.depth) * 16.0)
        .radius(k.radius.md)
        .child(press);
    if item.active {
        line = line.fill(k.c.layer_02);
    }
    if let Some((bot, enabled)) = item.new_chat {
        line = line.child(
            IconButton::new(&icons::PLUS)
                .label(format!("New chat with {}", item.title))
                .variant(IconButtonVariant::Ghost)
                .side(28.0)
                .disabled(!enabled)
                .on_press(move |s: &mut App| s.session.new_bot_chat(bot.clone()))
                .build(k),
        );
    }
    if let Some((kind, id)) = item.menu {
        let menu_key = format!("menu-{}", item.key);
        let opened = app.ui.bots.menu.as_deref() == Some(menu_key.as_str());
        let toggle = menu_key.clone();
        let trigger = IconButton::new(&icons::DOTS)
            .label(format!("More actions for {}", item.title))
            .variant(IconButtonVariant::Ghost)
            .side(28.0)
            .on_press(move |s: &mut App| {
                s.ui.bots.menu =
                    (s.ui.bots.menu.as_deref() != Some(toggle.as_str())).then(|| toggle.clone());
            })
            .build(k);
        let mut menu = Menu::new(menu_key)
            .trigger(trigger)
            .open(opened)
            .on_close(|s: &mut App| s.ui.bots.menu = None);
        if opened {
            for action in row_menu::actions(&kind, app.session.is_pinned(&id)) {
                let id = id.clone();
                let conversation = item.conversation.clone();
                let title = item.title.clone();
                menu = menu.item(
                    MenuItem::new(action.label())
                        .danger(action.is_danger())
                        .on_select(move |s: &mut App| {
                            run_action(s, action, &id, conversation.as_deref(), &title);
                        }),
                );
            }
        }
        line = line.child(menu.build(k, layer));
    }
    line
}

/// A small heading; collapsible when `toggle` names a section.
fn heading(app: &App, k: &Kit, title: &str, count: Option<String>, toggle: Option<&str>) -> El {
    let mut line = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .px(6.0)
        .pt(10.0)
        .pb(2.0)
        .min_h(28.0)
        .child(
            text(title.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if let Some(count) = count {
        line = line.child(text(count).font(k.ty.small).color(k.c.text_muted));
    }
    if let Some(name) = toggle {
        let shut = app.ui.bots.collapsed.contains(name);
        let name = name.to_owned();
        line = line
            .key(format!("head-{name}"))
            .radius(k.radius.md)
            .label(title.to_owned())
            .hover_fill(k.c.hover)
            .on_press(move |s: &mut App| {
                if !s.ui.bots.collapsed.remove(&name) {
                    s.ui.bots.collapsed.insert(name.clone());
                }
            })
            .child(widgets::icon(
                k,
                if shut {
                    &icons::CHEVRON_RIGHT
                } else {
                    &icons::CHEVRON_DOWN
                },
                14.0,
            ));
    }
    line
}

fn last_activity(chats: &[&ConversationSummary]) -> Option<String> {
    chats
        .iter()
        .filter_map(|chat| chat.last_message_at.clone())
        .max()
}

struct BotRow<'a> {
    bot: &'a BotSummary,
    name: String,
    main: Option<&'a ConversationSummary>,
}

fn bot_item(app: &App, entry: &BotRow<'_>) -> Item {
    let session = &app.session;
    let bot = entry.bot;
    let chats = session.state.bot_chats.get(&bot.id);
    let extra: Vec<&bot_chats::BotChat> = chats
        .map(bot_chats::live_chats)
        .unwrap_or_default()
        .into_iter()
        .filter(|chat| !chat.primary)
        .collect();
    let others: Vec<i64> = extra
        .iter()
        .filter_map(|chat| {
            session
                .state
                .conversations
                .iter()
                .find(|c| c.id == chat.id)
                .map(|c| c.unread_count)
        })
        .collect();
    let unread = rolled_up_unread(entry.main.map_or(0, |c| c.unread_count), &others);
    let mut subtitle = entry
        .main
        .filter(|c| c.last_message.as_ref().is_some_and(|m| !m.text.is_empty()))
        .map(|c| session.conversation_list_subtitle(c))
        .unwrap_or_else(|| {
            let mut role = bot.role.clone();
            if let Some(first) = role.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            role
        });
    if let Some(activity) = session.state.working.activity_of(&bot.id, Instant::now()) {
        subtitle = activity.label();
    }
    if !bot.enabled {
        subtitle = format!("Disabled \u{b7} {subtitle}");
    } else if !bot.live {
        subtitle = format!("Restart required \u{b7} {subtitle}");
    }
    if !extra.is_empty() {
        subtitle = format!("{} chats \u{b7} {subtitle}", extra.len() + 1);
    }
    let main_id = format!("dir:{}", bot.id);
    Item {
        key: format!("bot-{}", bot.id),
        title: entry.name.clone(),
        subtitle,
        unread,
        active: session.conversation == main_id,
        depth: 0,
        conversation: Some(main_id),
        menu: Some((
            RowKind::Bot {
                enabled: bot.enabled,
                removable: serabot_desktop::can_remove_bot(&bot.id, &bot.role),
                needs_setup: !bot.enabled && bot.role != "orchestrator",
            },
            bot.id.clone(),
        )),
        open: Open::Bot(bot.id.clone()),
        new_chat: Some((bot.id.clone(), bot.enabled)),
    }
}

fn thread_item(app: &App, chat: &ConversationSummary, depth: u8, archived: bool) -> Item {
    let session = &app.session;
    let kind = if chat.id.starts_with("room:") {
        RowKind::Group { archived }
    } else {
        RowKind::Thread { archived }
    };
    Item {
        key: format!("thread-{}", chat.id),
        title: session.conversation_label(chat),
        subtitle: session.conversation_list_subtitle(chat),
        unread: chat.unread_count,
        active: session.conversation == chat.id,
        depth,
        conversation: Some(chat.id.clone()),
        menu: Some((kind, chat.id.clone())),
        open: if archived {
            Open::Nothing
        } else {
            Open::Conversation(chat.id.clone())
        },
        new_chat: None,
    }
}

/// The rows under the active bot: its other chats.
fn recent_chats(app: &App, k: &Kit, bot: &str, list: &mut Vec<El>, layer: &mut Vec<El>) {
    let session = &app.session;
    let Some(chats) = session.state.bot_chats.get(bot) else {
        return;
    };
    let live = bot_chats::live_chats(chats);
    let current = &session.conversation;
    let active = live.iter().any(|chat| &chat.id == current) || *current == format!("dir:{bot}");
    if !active || live.len() < 2 {
        return;
    }
    list.push(el().pl(16.0).child(heading(
        app,
        k,
        "Recent chats",
        Some(live.len().to_string()),
        Some("recent"),
    )));
    if app.ui.bots.collapsed.contains("recent") {
        return;
    }
    let (shown, hidden) = bot_chats::visible_chats(&live, false, current);
    for chat in shown {
        let mut title = bot_chats::chat_title(chat);
        if &chat.id == current && title.starts_with("New conversation") {
            title = session.conversation_title();
        }
        let when = chat.last_message_at.as_deref().unwrap_or(&chat.created_at);
        let mut meta = Vec::new();
        if chat.primary {
            meta.push("Main".to_owned());
        }
        meta.push(bot_chats::format_turn_count(chat.turns));
        meta.push(bot_chats::format_relative_time(when, now_secs()));
        let item = Item {
            key: format!("chat-{}", chat.id),
            title,
            subtitle: meta.join(" \u{b7} "),
            unread: 0,
            active: &chat.id == current,
            depth: 1,
            conversation: Some(chat.id.clone()),
            menu: (!chat.primary).then(|| (RowKind::Thread { archived: false }, chat.id.clone())),
            open: Open::Conversation(chat.id.clone()),
            new_chat: None,
        };
        list.push(item_row(app, k, item, layer));
    }
    if hidden > 0 || live.len() > 1 {
        list.push(
            el().pl(16.0).child(
                Button::new("All chats\u{2026}")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| {
                        s.session
                            .open_page(serabot_desktop::session::Section::Conversations);
                    })
                    .build(k),
            ),
        );
    }
}

fn new_menu(app: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let opened = app.ui.bots.menu.as_deref() == Some("new");
    let trigger = Button::new("New")
        .variant(ButtonVariant::Neutral)
        .on_press(|s: &mut App| {
            s.ui.bots.menu = (s.ui.bots.menu.as_deref() != Some("new")).then(|| "new".to_owned());
        })
        .build(k)
        .key("new-menu")
        .label("New");
    let mut menu = Menu::new("new-menu-list")
        .trigger(trigger)
        .open(opened)
        .on_close(|s: &mut App| s.ui.bots.menu = None);
    if opened {
        for bot in app.session.state.listed_bots.iter().filter(|b| b.enabled) {
            let id = bot.id.clone();
            menu = menu.item(
                MenuItem::new(format!(
                    "Chat with {}",
                    app.session.bot_display_name(&bot.id)
                ))
                .on_select(move |s: &mut App| {
                    s.ui.bots.menu = None;
                    s.session.open_bot_chat(id.clone());
                }),
            );
        }
        let entry = |label: &str, run: fn(&mut App)| {
            MenuItem::new(label).on_select(move |s: &mut App| {
                s.ui.bots.menu = None;
                run(s);
            })
        };
        menu = menu
            .separator()
            .item(entry("New group chat", dialogs::open_new_group))
            .item(entry("New folder", |s| {
                dialogs::open_new_chat(s, Some(serabot_desktop::ConversationKind::Group));
            }))
            .item(entry("New section", |s| {
                dialogs::open_new_chat(s, Some(serabot_desktop::ConversationKind::Section));
            }))
            .separator()
            .item(entry("New bot", dialogs::open_new_bot))
            .item(entry("Meet your team", dialogs::open_team));
    }
    menu.build(k, layer)
}

pub fn sidebar(app: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let session = &app.session;
    let state = &session.state;
    let needle = app.ui.bots.search.text.trim().to_lowercase();

    let header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text("Chats")
                .font(crate::app::theme::SECTION_TITLE)
                .color(k.c.text_base)
                .role("heading")
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            IconButton::new(&icons::ROBOT)
                .label("Manage bots".to_owned())
                .help("Manage bots".to_owned())
                .variant(IconButtonVariant::Ghost)
                .side(28.0)
                .on_press(|s: &mut App| s.ui.bots.manage = true)
                .build(k)
                .key("manage-bots"),
        )
        .child(new_menu(app, k, layer));
    let mut search = row().w_full().items_center().gap(4.0).child(
        el().grow(1.0).min_w(0.0).child(
            TextInput::new(&app.ui.bots.search)
                .placeholder("Search chats")
                .label("Search chats")
                .on_edit(|s: &mut App| &mut s.ui.bots.search)
                .on_key(|s: &mut App, event, _: &mut Tx| {
                    let clear = event.key == rune::Key::Escape && !s.ui.bots.search.text.is_empty();
                    if clear {
                        s.ui.bots.search = TextEdit::new("");
                    }
                    clear
                })
                .build(k),
        ),
    );
    if !needle.is_empty() {
        search = search.child(
            Button::new("Clear")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.bots.search = TextEdit::new(""))
                .build(k),
        );
    }

    let mut list: Vec<El> = Vec::new();
    if let Some(chat) = app.ui.bots.undo.clone() {
        list.push(
            row()
                .w_full()
                .role("status")
                .items_center()
                .gap(4.0)
                .child(widgets::muted(k, "Chat archived").grow(1.0).min_w(0.0))
                .child(
                    Button::new("Undo")
                        .variant(ButtonVariant::Neutral)
                        .on_press(move |s: &mut App| {
                            s.session.unarchive_conversation(chat.clone());
                            s.ui.bots.undo = None;
                        })
                        .build(k),
                )
                .child(
                    Button::new("Dismiss")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.ui.bots.undo = None)
                        .build(k),
                ),
        );
    }

    if !state.conversations_loaded {
        list.push(
            col()
                .w_full()
                .gap(10.0)
                .padding(6.0)
                .label("Loading chats")
                .children((0..5).map(|_| Skeleton::new().height(28.0).build(k))),
        );
    } else {
        rows(app, k, &needle, &mut list, layer);
    }

    col()
        .key("bots-sidebar")
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(8.0)
        .padding(8.0)
        .child(header)
        .child(search)
        .child(
            col()
                .key("bots-sidebar-list")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(col().w_full().gap(2.0).children(list))
                .scroll_bar(k),
        )
}

fn rows(app: &App, k: &Kit, needle: &str, list: &mut Vec<El>, layer: &mut Vec<El>) {
    let session = &app.session;
    let state = &session.state;
    let matches = |value: &str| needle.is_empty() || value.to_lowercase().contains(needle);
    let mut any = false;

    let shown: Vec<BotRow<'_>> = state
        .listed_bots
        .iter()
        .filter_map(|bot| {
            let name = session.bot_display_name(&bot.id);
            let main_id = format!("dir:{}", bot.id);
            let hit = matches(&name)
                || matches(&format!("bot {}", bot.role))
                || !bot_chats::chats_matching(state.bot_chats.get(&bot.id), needle).is_empty();
            hit.then(|| BotRow {
                bot,
                name,
                main: state.conversations.iter().find(|c| c.id == main_id),
            })
        })
        .collect();
    if !shown.is_empty() {
        any = true;
        let total = state.shipped_bots.len();
        let count = if total > state.listed_bots.len() {
            format!("{} of {total} built-in", state.listed_bots.len())
        } else {
            shown.len().to_string()
        };
        list.push(heading(app, k, "Bots", Some(count), Some("bots")));
        if !app.ui.bots.collapsed.contains("bots") {
            let keys: Vec<BotKey> = shown
                .iter()
                .map(|entry| BotKey {
                    name: entry.name.clone(),
                    pinned: session.is_pinned(&entry.bot.id),
                    unread: entry.main.map_or(0, |c| c.unread_count),
                    last_at: entry.main.and_then(|c| last_activity(&[c])),
                })
                .collect();
            let order = bot_groups::order(&keys, &today());
            let groups = order.windows(2).any(|pair| pair[0].1 != pair[1].1);
            let mut last = None;
            for (index, group) in order {
                if needle.is_empty() && groups && last != Some(group) {
                    last = Some(group);
                    list.push(heading(app, k, group.title(), None, None));
                }
                let entry = &shown[index];
                list.push(item_row(app, k, bot_item(app, entry), layer));
                if needle.is_empty() {
                    recent_chats(app, k, &entry.bot.id, list, layer);
                }
            }
        }
    }
    if state.shipped_bots.len() > state.listed_bots.len() {
        list.push(
            el().child(
                Button::new("Add more bots")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.session.open_bots_tab())
                    .build(k),
            ),
        );
    }

    let listed: Vec<String> = state
        .listed_bots
        .iter()
        .map(|bot| format!("dir:{}", bot.id))
        .collect();
    let others: Vec<&ConversationSummary> = state
        .conversations
        .iter()
        .filter(|c| !listed.contains(&c.id) && !bot_chats::is_extra_chat_id(&c.id))
        .collect();
    let label_matches = |c: &ConversationSummary| matches(&session.conversation_label(c));

    // Sections, with their children and one level of grandchildren.
    for section in others.iter().filter(|c| c.normalized_kind() == "section") {
        let mut children = Vec::new();
        for child in others
            .iter()
            .filter(|c| c.parent_id.as_deref() == Some(section.id.as_str()))
        {
            let grand: Vec<_> = others
                .iter()
                .filter(|c| {
                    child.normalized_kind() == "group"
                        && c.parent_id.as_deref() == Some(child.id.as_str())
                        && label_matches(c)
                })
                .collect();
            if label_matches(child) || !grand.is_empty() {
                children.push((child, 1));
                children.extend(grand.into_iter().map(|c| (c, 2)));
            }
        }
        if children.is_empty() && !label_matches(section) {
            continue;
        }
        any = true;
        let name = format!("section-{}", section.id);
        let title = session.conversation_label(section);
        list.push(heading(app, k, &title, None, Some(&name)));
        if !app.ui.bots.collapsed.contains(&name) {
            for (child, depth) in children {
                list.push(item_row(
                    app,
                    k,
                    thread_item(app, child, depth, false),
                    layer,
                ));
            }
        }
    }

    let mut roots: Vec<&&ConversationSummary> = others
        .iter()
        .filter(|c| c.parent_id.is_none() && c.normalized_kind() != "section" && label_matches(c))
        .collect();
    roots.sort_by(|a, b| {
        (b.id.starts_with("room:"), &b.updated_at).cmp(&(a.id.starts_with("room:"), &a.updated_at))
    });
    let mut last_room = None;
    for chat in roots {
        any = true;
        let room = chat.id.starts_with("room:");
        if last_room != Some(room) {
            last_room = Some(room);
            list.push(heading(
                app,
                k,
                if room { "Groups" } else { "Chats" },
                None,
                None,
            ));
        }
        list.push(item_row(app, k, thread_item(app, chat, 0, false), layer));
    }

    if !any {
        list.push(if needle.is_empty() {
            widgets::empty(
                k,
                &icons::CHAT,
                "No chats yet",
                "Start a conversation with one of your bots.",
                Some(
                    Button::new("New chat")
                        .variant(ButtonVariant::Submit)
                        .on_press(|s: &mut App| {
                            dialogs::open_new_chat(
                                s,
                                Some(serabot_desktop::ConversationKind::Direct),
                            );
                        })
                        .build(k),
                ),
            )
        } else {
            widgets::empty(
                k,
                &icons::SEARCH,
                "No chats match",
                "Try a different word, or clear the search.",
                Some(
                    Button::new("Clear search")
                        .variant(ButtonVariant::Neutral)
                        .on_press(|s: &mut App| s.ui.bots.search = TextEdit::new(""))
                        .build(k),
                ),
            )
        });
    }

    if needle.is_empty() {
        let open = app.ui.bots.collapsed.contains("archived");
        let mut head = heading(app, k, "Archived", None, None)
            .key("head-archived")
            .radius(k.radius.md)
            .label("Archived")
            .hover_fill(k.c.hover)
            .on_press(|s: &mut App| {
                // Closed is the normal state here, so presence means open.
                if !s.ui.bots.collapsed.remove("archived") {
                    s.ui.bots.collapsed.insert("archived".into());
                    s.session.load_archived();
                }
            });
        head = head.child(widgets::icon(
            k,
            if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            14.0,
        ));
        list.push(head);
        if open {
            if !state.archived_loaded {
                list.push(widgets::muted(k, "Loading archived chats\u{2026}"));
            } else if state.archived.is_empty() {
                list.push(widgets::muted(k, "Nothing is archived."));
            }
            for chat in &state.archived {
                list.push(item_row(app, k, thread_item(app, chat, 0, true), layer));
            }
        }
    }
}
