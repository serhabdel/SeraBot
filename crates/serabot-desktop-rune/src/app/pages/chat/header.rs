//! The bar over the transcript: which chat this is, its model, search, and its menu.

use rune::{El, Key, KeyEvent, LiveRegion, TextEdit, Tx, col, row};
use rune_kit::{
    BadgeVariant, Button, ButtonVariant, Dialog, IconButton, IconButtonVariant, Keybind, Kit, Menu,
    MenuItem, Placement, Popover, ScrollBar as _, Skeleton, TextInput,
};
use serabot_desktop::bot_chats;
use serabot_desktop::chat_compose;
use serabot_desktop::chat_index::{self, IndexEntry, IndexRowInput};
use serabot_desktop::row_menu::{RowAction, RowKind, header_actions};
use serabot_desktop::session::{Section, ToastTone};
use serabot_desktop::{ConversationSummary, can_remove_bot, teams, workflows};

use super::helpers::{self, badge, button, ghost_icon, line, para};
use super::rows::{self, Row};
use super::{Find, Popup, close_popup, feed, group, live, picker, room, room_mut, toggle_popup};
use crate::app::{App, avatars, icons};

/// Below this the model chip shows its name only and secondary facts move to the menu.
const NARROW: f32 = 1_100.0;
const MAX_TITLE: usize = 120;

pub fn conversation(s: &App) -> Option<&ConversationSummary> {
    let state = &s.session.state;
    state
        .conversations
        .iter()
        .chain(&state.archived)
        .find(|chat| chat.id == s.session.conversation)
}

/// What the menu acts on: the kind of row, and the id a pin is kept under.
fn subject(s: &App) -> (RowKind, String) {
    let id = &s.session.conversation;
    let archived = conversation(s).is_some_and(|chat| chat.archived_at.is_some());
    if bot_chats::is_extra_chat_id(id) {
        return (RowKind::Thread { archived }, id.clone());
    }
    if let Some(bot) = s.session.conversation_bot(id)
        && let Some(found) = s.session.state.listed_bots.iter().find(|b| b.id == bot)
    {
        let kind = RowKind::Bot {
            enabled: found.enabled,
            removable: can_remove_bot(&found.id, &found.role),
            needs_setup: !found.enabled && found.role != "orchestrator",
        };
        return (kind, bot);
    }
    if teams::is_room(id) {
        (RowKind::Group { archived }, id.clone())
    } else {
        (RowKind::Thread { archived }, id.clone())
    }
}

pub fn view(s: &App, k: &Kit, window: f32, layer: &mut Vec<El>) -> El {
    let session = &s.session;
    let narrow = window < NARROW;
    let bot = session.conversation_bot(&session.conversation);
    let title = session.conversation_title();
    let glyph = match &bot {
        Some(bot) => session.bot_avatar(bot),
        None => title
            .chars()
            .next()
            .unwrap_or('#')
            .to_uppercase()
            .to_string(),
    };
    let mut copy =
        col()
            .grow(1.0)
            .min_w(0.0)
            .child(title_popover(s, k, &title, bot.as_deref(), layer));
    if let Some(under) = subtitle(s) {
        copy = copy.child(line(under, k.ty.small, k.c.text_muted).pl(8.0));
    }
    let mut bar = row()
        .key("chat-header")
        .w_full()
        .min_h(56.0)
        .items_center()
        .gap(6.0)
        .pl(16.0)
        .pr(10.0)
        .py(6.0)
        .child(avatars::conversation(
            s,
            k,
            &session.conversation,
            &glyph,
            28.0,
        ))
        .child(copy);
    if let Some(parent) = conversation(s).and_then(|chat| chat.branched_from.clone())
        && !narrow
    {
        bar = bar.child(
            Button::new("Branched")
                .icon(&icons::BRANCH)
                .variant(ButtonVariant::GhostMuted)
                .help("Open the chat this one was branched from")
                .on_press(move |s: &mut App| s.session.open_conversation(parent.clone()))
                .build(k),
        );
    }
    if !session.state.connected || session.link_down {
        bar = bar.child(badge(k, "Offline", BadgeVariant::Danger));
    } else if session.state.auto_approve {
        bar = bar.child(
            Button::new("Auto-approve on")
                .icon(&icons::SHIELD)
                .variant(ButtonVariant::Warning)
                .help("Bots in this chat act without asking. Press to turn it off.")
                .on_press(|s: &mut App| s.session.request_auto_approve(false))
                .build(k)
                .key("auto-approve-on"),
        );
    }
    if picker::shown(s) {
        bar = bar.child(picker::chip(s, k, narrow, layer));
    }
    bar = bar.child(
        IconButton::new(&icons::SEARCH)
            .label("Search this chat")
            .help("Search this chat (Ctrl+F)")
            .variant(IconButtonVariant::Ghost)
            .side(32.0)
            .on_press(|s: &mut App, tx: &mut Tx| {
                if room(s).find.is_some() {
                    room_mut(s).find = None;
                } else {
                    open_find(s, tx);
                }
            })
            .build(k)
            .key("open-find"),
    );
    if let Some(index) = index_popover(s, k, layer) {
        bar = bar.child(index);
    }
    bar.child(more_menu(s, k, layer))
}

/// What the chat is doing, or what kind of chat it is.
fn subtitle(s: &App) -> Option<String> {
    let session = &s.session;
    let running = session
        .state
        .task
        .as_ref()
        .is_some_and(|t| !t.status.terminal());
    if !session.state.approvals.is_empty() {
        return Some("Waiting for your approval".to_owned());
    }
    if running {
        let name = live::active_name(s);
        return Some(match session.state.activity.running_step() {
            Some(step) => format!("{name} is {}", step.label),
            None => format!("{name} is working"),
        });
    }
    conversation(s).map(|chat| helpers::plain(&session.conversation_subtitle(chat)))
}

// The title and the chats of this bot

fn title_popover(s: &App, k: &Kit, title: &str, bot: Option<&str>, layer: &mut Vec<El>) -> El {
    let open = room(s).popup == Some(Popup::History);
    let trigger = Button::new(title.to_owned())
        .help(format!("{title}. Other chats"))
        .variant(ButtonVariant::Ghost)
        .trailing(rune::icon(&icons::CHEVRON_DOWN, 14.0).color(k.c.icon_muted))
        .expanded(open)
        .on_press(|s: &mut App| {
            if let Some(bot) = s.session.conversation_bot(&s.session.conversation)
                && !s.session.state.bot_chats_loaded.contains(&bot)
            {
                s.session.load_bot_chats(bot);
            }
            toggle_popup(s, Popup::History);
        })
        .build(k)
        .key("chat-title")
        .max_w_full()
        .min_w(0.0);
    let Some(bot) = bot else {
        return Button::new(title.to_owned())
            .help("Open all conversations")
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut App| s.session.open_page(Section::Conversations))
            .build(k)
            .key("chat-title")
            .max_w_full()
            .min_w(0.0);
    };
    let mut popover = Popover::new("chat-history")
        .open(open)
        .trigger(trigger)
        .placement(Placement::BottomStart)
        .width(340.0)
        .label("Chats with this bot")
        .on_close(close_popup);
    if open {
        popover = popover.child(history(s, k, bot));
    }
    popover.build(k, layer)
}

fn history(s: &App, k: &Kit, bot: &str) -> El {
    let state = &s.session.state;
    let list = state.bot_chats.get(bot);
    let entries = bot_chats::switcher_entries(list, bot, &s.session.conversation);
    let many = entries.len() > 6;
    let groups = bot_chats::filter_and_group_switcher_entries(
        entries,
        &room(s).history_query.text,
        &helpers::today(),
        u64::try_from(workflows::now_secs()).unwrap_or(0),
    );
    let mut body = col().w_full().gap(6.0);
    if many {
        body = body.child(
            TextInput::new(&room(s).history_query)
                .label("Search chats")
                .placeholder("Search chats")
                .width(None)
                .autofocus()
                .on_edit(|s: &mut App| &mut room_mut(s).history_query)
                .build(k),
        );
    }
    let mut rows = col()
        .key("history-list")
        .w_full()
        .max_h(320.0)
        .scroll(rune::ScrollSpec::default());
    if list.is_none() && !state.bot_chats_loaded.contains(bot) {
        rows = rows.child(Skeleton::new().lines(3).build(k));
    }
    if groups.is_empty() {
        rows = rows.child(para("No chat matches.", k.ty.ui, k.c.text_muted).padding(10.0));
    }
    for group in groups {
        rows = rows.child(
            line(group.label, k.ty.small_medium, k.c.text_faint)
                .px(10.0)
                .pt(8.0)
                .pb(2.0),
        );
        for entry in group.entries {
            let id = entry.id.clone();
            let content = row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(line(entry.title.clone(), k.ty.ui, k.c.text_base).grow(1.0))
                .child(para(
                    entry.relative_time.clone(),
                    k.ty.small,
                    k.c.text_faint,
                ));
            rows = rows.child(
                helpers::press_row(k, format!("history-{}", entry.id), entry.active, content)
                    .a11y_selected(entry.active)
                    .on_press(move |s: &mut App| {
                        close_popup(s);
                        s.session.open_conversation(id.clone());
                    }),
            );
        }
    }
    let new = bot.to_owned();
    body.child(rows.scroll_bar(k)).child(
        row()
            .w_full()
            .gap(8.0)
            .child(button(k, "New chat", ButtonVariant::Neutral, move |s| {
                close_popup(s);
                s.session.new_bot_chat(new.clone());
            }))
            .child(button(k, "All conversations", ButtonVariant::Ghost, |s| {
                close_popup(s);
                s.session.open_page(Section::Conversations);
            })),
    )
}

// The menu

fn act(s: &mut App, action: RowAction, pin: &str) {
    let id = pin.to_owned();
    let chat = s.session.conversation.clone();
    match action {
        RowAction::FinishSetup => s.session.open_onboarding(id),
        RowAction::Settings => s.session.open_bot_settings(id),
        RowAction::Pin | RowAction::Unpin => s.session.toggle_pin(id),
        RowAction::SwitchOn => s.session.set_bot_enabled(id, true),
        RowAction::SwitchOff => s.session.set_bot_enabled(id, false),
        // The bots sidebar shows the confirmation.
        RowAction::DeleteBot => s.session.ask_delete_bot(id),
        RowAction::Rename => {
            let title = s.session.conversation_title();
            let room = room_mut(s);
            room.rename = TextEdit::new(title);
            room.popup = Some(Popup::Rename);
        }
        RowAction::SetImage => s.session.pick_group_image(id),
        RowAction::Archive => {
            s.session.archive_conversation(chat);
            s.session.push_toast_with_action(
                ToastTone::Ok,
                "Chat archived. It is still in Conversations, where you can restore it.",
                serabot_desktop::session::ToastAction::OpenSection(Section::Conversations),
            );
        }
        RowAction::Unarchive => {
            s.session.unarchive_conversation(chat);
            s.session.push_toast(ToastTone::Ok, "Chat restored.");
        }
    }
}

fn action_icon(action: RowAction) -> &'static rune::Icon {
    match action {
        RowAction::FinishSetup => &icons::SPARKLES,
        RowAction::Settings => &icons::SETTINGS,
        RowAction::Pin | RowAction::Unpin => &icons::STAR,
        RowAction::SwitchOn | RowAction::SwitchOff => &icons::BOLT,
        RowAction::DeleteBot | RowAction::Archive => &icons::TRASH,
        RowAction::Rename => &icons::EDIT,
        RowAction::SetImage => &icons::IMAGE,
        RowAction::Unarchive => &icons::UNDO,
    }
}

fn more_menu(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let session = &s.session;
    let (kind, pin) = subject(s);
    let accepts = session.conversation_accepts_turns();
    let mut menu = Menu::new("chat-menu")
        .label("Chat options")
        .open(room(s).popup == Some(Popup::More))
        .placement(Placement::BottomEnd)
        .trigger(
            IconButton::new(&icons::DOTS)
                .label("Chat options")
                .variant(IconButtonVariant::Ghost)
                .side(32.0)
                .build(k)
                .key("chat-more"),
        )
        .on_toggle(|s: &mut App| toggle_popup(s, Popup::More))
        .on_close(close_popup);
    if let Some(bot) = session.conversation_bot(&session.conversation) {
        menu = menu.item(
            MenuItem::new("New chat")
                .icon(&icons::PLUS)
                .on_select(move |s: &mut App| s.session.new_bot_chat(bot.clone())),
        );
    }
    if let Some(parent) = conversation(s).and_then(|chat| chat.branched_from.clone()) {
        menu = menu.item(
            MenuItem::new("Open the original chat")
                .icon(&icons::BRANCH)
                .on_select(move |s: &mut App| s.session.open_conversation(parent.clone())),
        );
    }
    menu = menu
        .item(
            MenuItem::new("Copy chat as Markdown")
                .icon(&icons::COPY)
                .on_select_tx(
                    |s: &mut App, tx: &mut Tx| match s.session.conversation_markdown() {
                        Some(text) => {
                            tx.copy(text);
                            s.session
                                .push_toast(ToastTone::Ok, "Chat copied as Markdown.");
                        }
                        None => s
                            .session
                            .push_toast(ToastTone::Info, "There is nothing to copy yet."),
                    },
                ),
        )
        .item(
            MenuItem::new("Reload")
                .icon(&icons::REFRESH)
                .on_select(|s: &mut App| s.session.refresh()),
        );
    if session.panel.session_active() {
        menu = menu.item(
            MenuItem::new("Watch the browser")
                .icon(&icons::GLOBE)
                .on_select(|s: &mut App| s.session.open_page(Section::Browser)),
        );
    }
    if accepts && session.state.connected {
        let on = session.state.auto_approve;
        menu = menu.item(
            MenuItem::new("Auto-approve")
                .icon(&icons::SHIELD)
                .description("Bots act without asking you first")
                .checked(on)
                .on_select(move |s: &mut App| s.session.request_auto_approve(!on)),
        );
    }
    menu = menu.separator();
    if teams::is_room(&session.conversation) {
        menu = menu.item(
            MenuItem::new("Members and rules")
                .icon(&icons::USERS)
                .on_select(group::open),
        );
    }
    let renames = matches!(
        kind,
        RowKind::Thread { archived: false } | RowKind::Group { archived: false }
    );
    let actions = renames
        .then_some(RowAction::Rename)
        .into_iter()
        .chain(header_actions(&kind, session.is_pinned(&pin)));
    for action in actions {
        let pin = pin.clone();
        let label = match action {
            RowAction::Settings => "Bot settings",
            RowAction::Pin => "Pin to the sidebar",
            RowAction::Unpin => "Unpin from the sidebar",
            other => other.label(),
        };
        menu = menu.item(
            MenuItem::new(label)
                .icon(action_icon(action))
                .danger(action == RowAction::DeleteBot)
                .on_select(move |s: &mut App| act(s, action, &pin)),
        );
    }
    menu.build(k, layer)
}

// Dialogs

pub fn overlays(s: &App, k: &Kit, layer: &mut Vec<El>) {
    if s.session.auto_approve_confirming {
        Dialog::alert("auto-approve", "Turn on auto-approve for this chat?")
            .open(true)
            .description(
                "Its bots can then send email, upload and delete files without asking you first. \
                 Policy checks and the audit log still apply.",
            )
            .footer(dialog_buttons(
                button(k, "Cancel", ButtonVariant::Ghost, |s| {
                    s.session.cancel_auto_approve();
                }),
                button(k, "Turn on", ButtonVariant::Warning, |s| {
                    s.session.confirm_auto_approve();
                }),
            ))
            .on_close(|s: &mut App| s.session.cancel_auto_approve())
            .build(k, layer);
    }
    match room(s).popup {
        Some(Popup::Rename) => rename_dialog(s, k, layer),
        Some(Popup::Shortcuts) => shortcuts(s, k, layer),
        _ => {}
    }
}

fn dialog_buttons(cancel: El, confirm: El) -> El {
    row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(cancel)
        .child(confirm)
}

fn finish_rename(s: &mut App) {
    let title = room(s).rename.text.trim().to_owned();
    if title.is_empty() {
        return;
    }
    let id = s.session.conversation.clone();
    close_popup(s);
    s.session.rename_conversation(id, title);
}

fn rename_dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let edit = &room(s).rename;
    let empty = edit.text.trim().is_empty();
    let mut body = col().w_full().gap(6.0).child(
        TextInput::new(edit)
            .label("Chat name")
            .width(None)
            .max_len(MAX_TITLE)
            .autofocus()
            .on_edit(|s: &mut App| &mut room_mut(s).rename)
            .on_submit(|s: &mut App, _: &mut Tx| finish_rename(s))
            .build(k)
            .key("rename-field"),
    );
    if empty {
        body = body.child(para("A name is required.", k.ty.small, k.c.danger.fg));
    }
    Dialog::new("rename-chat", "Rename chat")
        .open(true)
        .width(420.0)
        .child(body)
        .footer(dialog_buttons(
            button(k, "Cancel", ButtonVariant::Ghost, close_popup),
            Button::new("Rename")
                .variant(ButtonVariant::Contrast)
                .disabled(empty)
                .on_press(finish_rename)
                .build(k)
                .key("rename-save"),
        ))
        .on_close(close_popup)
        .build(k, layer);
}

fn shortcuts(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let mut body = col().w_full().gap(4.0);
    let mut heading = "";
    for (group, keys, words) in chat_compose::shortcut_rows(s.session.prefs.enter_sends) {
        if group != heading {
            heading = group;
            body = body.child(line(group, k.ty.ui_medium, k.c.text_base).pt(8.0));
        }
        let mut caps = row().gap(6.0).items_center();
        for (index, chord) in keys.split('/').filter(|c| !c.is_empty()).enumerate() {
            if index > 0 {
                caps = caps.child(para("or", k.ty.small, k.c.text_faint));
            }
            caps = caps.child(Keybind::new(&chord.split('+').collect::<Vec<_>>()).build(k));
        }
        if keys == "/" {
            caps = caps.child(Keybind::new(&["/"]).build(k));
        }
        body = body.child(
            row()
                .w_full()
                .min_h(28.0)
                .items_center()
                .gap(12.0)
                .child(para(helpers::plain(words), k.ty.ui, k.c.text_muted).grow(1.0))
                .child(caps),
        );
    }
    Dialog::new("shortcuts-dialog", "Keyboard shortcuts")
        .open(true)
        .width(480.0)
        .child(body)
        .on_close(close_popup)
        .build(k, layer);
}

// Search

pub fn open_find(s: &mut App, tx: &mut Tx) {
    room_mut(s).find.get_or_insert_with(Find::default);
    tx.focus_when_shown_in("find", "input", false);
}

fn find_matches(s: &App) -> Vec<String> {
    let Some(find) = &room(s).find else {
        return Vec::new();
    };
    let needle = find.query.text.trim().to_lowercase();
    rows::messages(s)
        .iter()
        .filter(|message| helpers::matches_find(&message.haystack, &needle))
        .map(|message| message.id.clone())
        .collect()
}

fn step_find(s: &mut App, forward: bool, tx: &mut Tx) {
    let matches = find_matches(s);
    let Some(find) = &mut room_mut(s).find else {
        return;
    };
    if matches.is_empty() {
        return;
    }
    let last = matches.len() - 1;
    find.index = match (forward, find.index) {
        (true, at) if at >= last => 0,
        (true, at) => at + 1,
        (false, 0) => last,
        (false, at) => at.min(last + 1) - 1,
    };
    let id = matches[find.index].clone();
    feed::jump_to(s, tx, &id);
}

pub fn find_bar(s: &App, k: &Kit) -> Option<El> {
    let find = room(s).find.as_ref()?;
    let total = find_matches(s).len();
    let words = match (find.query.text.trim().is_empty(), total) {
        (true, _) => String::new(),
        (false, 0) => "No matches".to_owned(),
        (false, _) => format!("{} of {total}", find.index.min(total - 1) + 1),
    };
    let step = |icon, label: &str, forward: bool| {
        IconButton::new(icon)
            .label(label.to_owned())
            .help(label.to_owned())
            .variant(IconButtonVariant::Ghost)
            .side(32.0)
            .disabled(total == 0)
            .on_press(move |s: &mut App, tx: &mut Tx| step_find(s, forward, tx))
            .build(k)
    };
    Some(
        row().w_full().justify_center().px(20.0).pb(6.0).child(
            row()
                .key("find")
                .role("search")
                .w_full()
                .max_w(helpers::COLUMN)
                .items_center()
                .gap(4.0)
                .child(
                    TextInput::new(&find.query)
                        .label("Search this chat")
                        .placeholder("Search this chat")
                        .width(None)
                        .autofocus()
                        .on_edit(|s: &mut App| &mut room_mut(s).find.get_or_insert_default().query)
                        .on_change(find_newest)
                        .on_key_preview(|s: &mut App, event: &KeyEvent, tx: &mut Tx| {
                            let forward = match event.key {
                                Key::Enter => !event.mods.shift,
                                Key::Down => true,
                                Key::Up => false,
                                _ => return false,
                            };
                            step_find(s, forward, tx);
                            true
                        })
                        .build(k)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    para(words, k.ty.small, k.c.text_muted)
                        .role("status")
                        .live_region(LiveRegion::Polite)
                        .px(4.0),
                )
                .child(step(&icons::CHEVRON_UP, "Previous match", false))
                .child(step(&icons::CHEVRON_DOWN, "Next match", true))
                .child(ghost_icon(k, &icons::X, "Close search", |s| {
                    room_mut(s).find = None;
                })),
        ),
    )
}

/// Starts at the newest match, because that is where the reader is.
fn find_newest(s: &mut App, tx: &mut Tx) {
    let matches = find_matches(s);
    if let Some(id) = matches.last().cloned() {
        room_mut(s).find.get_or_insert_default().index = matches.len() - 1;
        feed::jump_to(s, tx, &id);
    }
}

// Pinned messages

pub fn pins_strip(s: &App, k: &Kit) -> Option<El> {
    let pins = &s.session.state.pins;
    let newest = pins.last()?;
    let open = room(s).popup == Some(Popup::Pins);
    let count = pins.len();
    let id = newest.id.clone();
    let mut strip = col()
        .key("pins")
        .role("region")
        .label("Pinned messages")
        .w_full()
        .px(20.0)
        .pb(4.0);
    let mut head = row().w_full().items_center().gap(4.0);
    if open {
        head = head.child(
            line(
                if count == 1 {
                    "1 pinned message".to_owned()
                } else {
                    format!("{count} pinned messages")
                },
                k.ty.ui_medium,
                k.c.text_base,
            )
            .px(10.0)
            .grow(1.0),
        );
    } else {
        head = head.child(
            helpers::press_row(
                k,
                "pinned-newest".into(),
                false,
                pin_line(k, &newest.content),
            )
            .on_press(move |s: &mut App, tx: &mut Tx| feed::jump_to(s, tx, &id))
            .grow(1.0)
            .min_w(0.0),
        );
    }
    let label = match (open, count) {
        (true, _) => "Hide".to_owned(),
        (false, 1) => "Manage".to_owned(),
        (false, n) => format!("All {n}"),
    };
    head = head.child(
        Button::new(label)
            .help("Pinned messages")
            .variant(ButtonVariant::GhostMuted)
            .expanded(open)
            .on_press(|s: &mut App| toggle_popup(s, Popup::Pins))
            .build(k)
            .key("pins-toggle"),
    );
    strip = strip.child(head);
    if open {
        let mut list = col()
            .key("pins-list")
            .w_full()
            .max_h(180.0)
            .scroll(rune::ScrollSpec::default())
            .role("list");
        for pin in pins {
            let (go, remove) = (pin.id.clone(), pin.id.clone());
            list = list.child(
                row()
                    .key(format!("pinned-{}", pin.id))
                    .role("listitem")
                    .w_full()
                    .items_center()
                    .gap(4.0)
                    .child(
                        helpers::press_row(
                            k,
                            format!("pinned-go-{}", pin.id),
                            false,
                            pin_line(k, &pin.content),
                        )
                        .on_press(move |s: &mut App, tx: &mut Tx| feed::jump_to(s, tx, &go))
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(
                        ghost_icon(k, &icons::X, "Unpin", move |s| {
                            s.session.unpin_message(&remove)
                        })
                        .key(format!("unpin-{}", pin.id)),
                    ),
            );
        }
        strip = strip.child(list.scroll_bar(k));
    }
    Some(strip)
}

fn pin_line(k: &Kit, content: &str) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(rune::icon(&icons::PIN, 14.0).color(k.c.icon_muted))
        .child(line(
            helpers::preview(content, 120),
            k.ty.ui,
            k.c.text_muted,
        ))
}

// The index of questions

fn index_entries(s: &App) -> Vec<IndexEntry> {
    let messages = rows::messages(s);
    chat_index::build_index(
        messages.iter().map(|m| IndexRowInput {
            id: &m.id,
            is_user: m.user,
            content: &m.content,
            stamp: &m.stamp,
            pinned: m.pinned,
        }),
        &s.session
            .state
            .pins
            .iter()
            .map(|pin| pin.id.as_str())
            .collect(),
    )
}

/// How many messages lie above the first row on screen.
fn reading_at(s: &App) -> Option<usize> {
    let top = room(s).top_row?;
    let above = rows::build(s)
        .iter()
        .take(top + 1)
        .filter(|row| matches!(row, Row::Message(_)))
        .count();
    Some(above.saturating_sub(1))
}

fn index_popover(s: &App, k: &Kit, layer: &mut Vec<El>) -> Option<El> {
    let open = room(s).popup == Some(Popup::Index);
    let entries = index_entries(s);
    if entries.len() < chat_index::MIN_INDEX_ENTRIES {
        return None;
    }
    let mut popover = Popover::new("chat-index")
        .open(open)
        .trigger(
            IconButton::new(&icons::LIST)
                .label("Jump to a question")
                .help("Jump to a question")
                .variant(IconButtonVariant::Ghost)
                .side(32.0)
                .expanded(open)
                .on_press(|s: &mut App| toggle_popup(s, Popup::Index))
                .build(k)
                .key("open-index"),
        )
        .placement(Placement::BottomEnd)
        .width(340.0)
        .label("Questions in this chat")
        .on_close(close_popup);
    if open {
        popover = popover.child(index_list(s, k, &entries));
    }
    Some(popover.build(k, layer))
}

fn index_list(s: &App, k: &Kit, entries: &[IndexEntry]) -> El {
    let active =
        chat_index::active_entry_index(entries, reading_at(s), room(s).away_from.is_none());
    let mut list = col()
        .key("index-list")
        .w_full()
        .max_h(320.0)
        .scroll(rune::ScrollSpec::default());
    let shown = chat_index::filter_entries(entries, &room(s).index_query.text);
    if shown.is_empty() {
        list = list.child(para("No question matches.", k.ty.ui, k.c.text_muted).padding(10.0));
    }
    for at in shown {
        let entry = &entries[at];
        let id = entry.message_id.clone();
        let mut content = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(line(entry.preview.clone(), k.ty.ui, k.c.text_base).grow(1.0));
        if entry.pinned {
            content = content.child(rune::icon(&icons::PIN, 12.0).color(k.c.icon_muted));
        }
        content = content.child(para(entry.stamp.clone(), k.ty.small, k.c.text_faint));
        list = list.child(
            helpers::press_row(
                k,
                format!("index-{}", entry.message_id),
                active == Some(at),
                content,
            )
            .a11y_selected(active == Some(at))
            .on_press(move |s: &mut App, tx: &mut Tx| {
                close_popup(s);
                feed::jump_to(s, tx, &id);
            }),
        );
    }
    col()
        .w_full()
        .gap(6.0)
        .child(
            TextInput::new(&room(s).index_query)
                .label("Search questions")
                .placeholder("Search questions")
                .width(None)
                .autofocus()
                .on_edit(|s: &mut App| &mut room_mut(s).index_query)
                .build(k),
        )
        .child(list.scroll_bar(k))
}
