//! The folder column and the message list: search, filters, bulk actions,
//! conversations and the scheduled and snoozed lists.

use rune::{El, Icon, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, IconButton, Kit, SegmentedControl, TextInput};
use serabot_desktop::MailMessageInfo;
use serabot_desktop::mail_view::{
    full_date_label, initials, parse_mail_date, sender_name, short_time_label,
};

use super::logic::{
    self, ListItem, MailFilter, Seed, ThreadInfo, folder_icon_and_label, is_starred, is_unread,
};
use super::{SCHEDULED, SNOOZED, Sheet, State, actions, now, offset_min, settings};
use crate::app::{App, icons, widgets};

fn folder_glyph(name: &str) -> &'static Icon {
    match name {
        "send" => &icons::SEND,
        "edit" => &icons::EDIT,
        "library" => &icons::LIBRARY,
        "trash" => &icons::TRASH,
        "alert" => &icons::ALERT,
        _ => &icons::FOLDER,
    }
}

/// A full-width row in the folder column.
fn nav_row(
    k: &Kit,
    key: String,
    glyph: &'static Icon,
    label: &str,
    active: bool,
    badge: usize,
    on_press: impl Fn(&mut App) + 'static,
) -> El {
    let mut line = row()
        .key(key)
        .w_full()
        .h(36.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .radius(k.radius.md)
        .role("button")
        .a11y_selected(active)
        .focusable(true)
        .hover_fill(k.c.hover)
        .on_press(on_press)
        .child(widgets::icon(k, glyph, 16.0))
        .child(
            text(label.to_owned())
                .font(if active { k.ty.ui_medium } else { k.ty.ui })
                .color(if active {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if badge > 0 {
        line = line.child(
            text(badge.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_accent)
                .label(format!("{badge} unread")),
        );
    }
    if active {
        line = line.fill(k.c.layer_02);
    }
    line
}

pub fn sidebar(k: &Kit, m: &State) -> El {
    let mut side = col().w_full().gap(2.0).padding(8.0);
    if let Some(status) = &m.status
        && status.accounts.len() > 1
    {
        side = side.child(heading(k, "Mailbox"));
        let mut choices: Vec<(Option<String>, String)> = Vec::new();
        if status.connected {
            choices.push((None, "Default".to_owned()));
        }
        choices.extend(
            status
                .accounts
                .iter()
                .filter(|a| !a.account.is_empty())
                .map(|a| (Some(a.account.clone()), a.account.clone())),
        );
        for (value, label) in choices {
            let active = m.account == value;
            side = side.child(nav_row(
                k,
                format!("mail-account-{label}"),
                &icons::USER,
                &label,
                active,
                0,
                move |s: &mut App| actions::switch_account(s, value.clone()),
            ));
        }
    }
    side = side.child(heading(k, "Folders"));
    let unread = m.messages.iter().filter(|x| is_unread(x)).count();
    for folder in &m.folders {
        let (glyph, label) = folder_icon_and_label(folder);
        let badge =
            if folder.eq_ignore_ascii_case("INBOX") && m.folder.eq_ignore_ascii_case("INBOX") {
                unread
            } else {
                0
            };
        let target = folder.clone();
        side = side.child(nav_row(
            k,
            format!("mail-folder-{folder}"),
            folder_glyph(glyph),
            &label,
            m.folder == *folder,
            badge,
            move |s: &mut App| actions::open_folder(s, target.clone()),
        ));
    }
    for (key, glyph, label) in [
        (SNOOZED, &icons::HISTORY, "Snoozed"),
        (SCHEDULED, &icons::SEND, "Scheduled"),
    ] {
        side = side.child(nav_row(
            k,
            format!("mail-folder-{label}"),
            glyph,
            label,
            m.folder == key,
            0,
            move |s: &mut App| actions::open_folder(s, key.to_owned()),
        ));
    }
    if !m.saved.is_empty() {
        side = side.child(heading(k, "Saved searches"));
        for saved in &m.saved {
            let query = saved.query.clone();
            let id = saved.id.clone();
            side = side.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(4.0)
                    .child(
                        nav_row(
                            k,
                            format!("mail-saved-{}", saved.id),
                            &icons::SEARCH,
                            &saved.name,
                            m.active_search == saved.query,
                            0,
                            move |s: &mut App| actions::submit_search(s, query.clone()),
                        )
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(
                        IconButton::new(&icons::X)
                            .label(format!("Remove saved search {}", saved.name))
                            .help(format!("Remove saved search {}", saved.name))
                            .on_press(move |s: &mut App| {
                                actions::delete_saved_search(s, id.clone())
                            })
                            .build(k),
                    ),
            );
        }
    }
    side.child(el().h(1.0).w_full().my(6.0).fill(k.c.border_weak))
        .child(nav_row(
            k,
            "mail-density".to_owned(),
            &icons::LIST,
            if m.compact {
                "Comfortable rows"
            } else {
                "Compact rows"
            },
            false,
            0,
            |s: &mut App| s.ui.mail.compact = !s.ui.mail.compact,
        ))
        .child(nav_row(
            k,
            "mail-sender".to_owned(),
            &icons::SHIELD,
            "Sender and delivery",
            false,
            0,
            settings::open_sender,
        ))
        .child(nav_row(
            k,
            "mail-signature".to_owned(),
            &icons::EDIT,
            "Signature",
            false,
            0,
            settings::open_signature,
        ))
        .child(nav_row(
            k,
            "mail-keys".to_owned(),
            &icons::KEY,
            "Shortcuts",
            false,
            0,
            |s: &mut App| {
                s.ui.mail.show_folders = false;
                s.ui.mail.sheet = Some(Sheet::Shortcuts);
            },
        ))
        .child(nav_row(
            k,
            "mail-accounts".to_owned(),
            &icons::CONNECTORS,
            "Manage accounts",
            false,
            0,
            |s: &mut App| {
                s.session
                    .open_page(serabot_desktop::session::Section::Integrations)
            },
        ))
}

fn heading(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.small_medium)
        .color(k.c.text_faint)
        .px(8.0)
        .py(4.0)
        .role("heading")
}

/// The middle column.
pub fn pane(s: &App, k: &Kit, narrow: bool) -> El {
    let m = &s.ui.mail;
    let col_ = col().min_h(0.0);
    if m.folder == SCHEDULED {
        return col_.child(scheduled(k, m, narrow));
    }
    if m.folder == SNOOZED {
        return col_.child(snoozed(k, m, narrow));
    }
    let mut pane = col_.child(toolbar(k, m, narrow));
    if m.search_help {
        pane = pane.child(search_help(k));
    }
    if !m.selection.is_empty() {
        pane = pane.child(bulk_bar(k, m));
    }
    let selected = match m.filter {
        MailFilter::All => 0,
        MailFilter::Unread => 1,
        MailFilter::Starred => 2,
    };
    pane = pane.child(
        row().w_full().px(8.0).pb(8.0).child(
            SegmentedControl::new(&["All", "Unread", "Starred"], Some(selected))
                .label("Show")
                .on_pick(|s: &mut App, i, _| {
                    s.ui.mail.filter =
                        [MailFilter::All, MailFilter::Unread, MailFilter::Starred][i.min(2)];
                })
                .build(k),
        ),
    );
    if let Some(err) = &m.error {
        pane = pane.child(row().w_full().px(8.0).pb(8.0).child(widgets::failed(
            k,
            err,
            actions::reload,
        )));
    }
    pane.child(widgets::scroll(k, "mail-rows", rows(k, m)))
}

/// The folder button of a narrow window, for any list header.
fn folders_button(k: &Kit) -> El {
    IconButton::new(&icons::FOLDER)
        .label("Open folders")
        .help("Folders, saved searches and settings")
        .on_press(|s: &mut App| s.ui.mail.show_folders = true)
        .build(k)
}

fn toolbar(k: &Kit, m: &State, narrow: bool) -> El {
    let mut top = row().w_full().items_center().gap(4.0);
    if narrow {
        top = top.child(folders_button(k));
    }
    top = top.child(
        TextInput::new(&m.search)
            .on_edit(|s: &mut App| &mut s.ui.mail.search)
            .label("Search mail")
            .placeholder("Search (from: subject: is:unread)")
            .leading_icon(&icons::SEARCH)
            .on_submit(|s: &mut App, _: &mut Tx| {
                let q = s.ui.mail.search.text.clone();
                actions::submit_search(s, q);
            })
            .build(k)
            .key("mail-in-search")
            .grow(1.0)
            .min_w(0.0),
    );
    if !m.search.text.is_empty() || !m.active_search.is_empty() {
        top = top.child(
            IconButton::new(&icons::X)
                .label("Clear search")
                .help("Clear search")
                .on_press(|s: &mut App| actions::submit_search(s, String::new()))
                .build(k),
        );
    }
    let can_save =
        !m.active_search.is_empty() && !m.saved.iter().any(|x| x.query == m.active_search);
    if can_save {
        top = top.child(
            IconButton::new(&icons::PLUS)
                .label("Save this search")
                .help("Save this search")
                .on_press(actions::save_search)
                .build(k),
        );
    }
    let unread = m.messages.iter().filter(|x| is_unread(x)).count();
    let title = if m.active_search.is_empty() {
        let name = folder_icon_and_label(&m.folder).1;
        if unread > 0 {
            format!("{name}, {unread} unread")
        } else {
            name
        }
    } else {
        format!("Results in {}", folder_icon_and_label(&m.folder).1)
    };
    let second = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(
            text(title)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .role("heading")
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            IconButton::new(&icons::ALERT_CIRCLE)
                .label("Toggle search tips")
                .help("Search tips")
                .pressed(m.search_help)
                .on_press(|s: &mut App| s.ui.mail.search_help = !s.ui.mail.search_help)
                .build(k),
        )
        .child(
            IconButton::new(&icons::THREADS)
                .label("Toggle conversation grouping")
                .help("Group messages into conversations")
                .pressed(m.conversations)
                .on_press(|s: &mut App| s.ui.mail.conversations = !s.ui.mail.conversations)
                .build(k),
        )
        .child(
            IconButton::new(&icons::REFRESH)
                .label("Refresh messages")
                .help("Refresh")
                .on_press(actions::reload)
                .build(k),
        );
    col()
        .w_full()
        .gap(6.0)
        .padding(8.0)
        .child(top)
        .child(second)
}

fn search_help(k: &Kit) -> El {
    let mut help = col()
        .w_full()
        .gap(4.0)
        .px(12.0)
        .pb(8.0)
        .child(widgets::muted(k, "Combine words with these filters:"));
    for (filter, meaning) in [
        ("from:anna", "sender"),
        ("to:bob", "recipient"),
        ("subject:invoice", "subject"),
        ("is:unread, is:starred", "read state and star"),
        ("has:attachment", "with a file"),
        ("after:2026-01-01", "sent on or after"),
        ("before:2026-06-30", "sent before"),
    ] {
        help = help.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text(filter)
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .w(148.0),
                )
                .child(text(meaning).font(k.ty.small).color(k.c.text_muted)),
        );
    }
    help
}

fn bulk_bar(k: &Kit, m: &State) -> El {
    let n = m.selection.len();
    let button = |glyph: &'static Icon, help: &str, f: fn(&mut App)| {
        IconButton::new(glyph)
            .label(help)
            .help(help)
            .on_press(f)
            .build(k)
    };
    col()
        .w_full()
        .gap(4.0)
        .px(8.0)
        .pb(8.0)
        .child(
            text(format!(
                "{n} message{} selected",
                if n == 1 { "" } else { "s" }
            ))
            .font(k.ty.ui_medium)
            .color(k.c.text_base),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(4.0)
                .child(button(&icons::LIBRARY, "Archive", |s| {
                    let uids = s.ui.mail.selection.uids();
                    actions::archive(s, uids);
                }))
                .child(button(&icons::TRASH, "Delete", |s| {
                    let uids = s.ui.mail.selection.uids();
                    actions::delete(s, uids);
                }))
                .child(button(&icons::EYE, "Mark read", |s| {
                    let uids = s.ui.mail.selection.uids();
                    actions::set_flags(s, uids, Some(true), None, Some("Marked as read"));
                }))
                .child(button(&icons::EYE_OFF, "Mark unread", |s| {
                    let uids = s.ui.mail.selection.uids();
                    actions::set_flags(s, uids, Some(false), None, Some("Marked as unread"));
                }))
                .child(button(&icons::STAR, "Star", |s| {
                    let uids = s.ui.mail.selection.uids();
                    actions::set_flags(s, uids, None, Some(true), Some("Starred"));
                }))
                .child(button(&icons::HISTORY, "Snooze", |s| {
                    let uids = s.ui.mail.selection.uids();
                    actions::open_snooze(s, uids);
                }))
                .child(el().grow(1.0))
                .child(
                    Button::new("Clear")
                        .help("Clear selection (Esc)")
                        .on_press(|s: &mut App| s.ui.mail.selection.clear())
                        .build(k),
                ),
        )
}

fn rows(k: &Kit, m: &State) -> El {
    let mut list = col().w_full().gap(1.0).px(4.0).pb(8.0).role("list");
    if m.loading_list && m.messages.is_empty() {
        for _ in 0..8 {
            list = list.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .padding(8.0)
                    .child(rune_kit::Skeleton::new().size(140.0, 14.0).build(k))
                    .child(rune_kit::Skeleton::new().size(260.0, 14.0).build(k)),
            );
        }
        return list;
    }
    let filtered = logic::filter_messages(&m.messages, m.filter);
    if filtered.is_empty() {
        if m.error.is_some() {
            return list;
        }
        let (title, detail) = if !m.active_search.is_empty() {
            (
                "No messages match your search.",
                "Try fewer words, or search the whole mailbox from another folder.",
            )
        } else if m.filter != MailFilter::All {
            (
                "Nothing here with this filter.",
                "Choose All to see every message.",
            )
        } else {
            ("You are all caught up.", "No messages in this folder.")
        };
        return list.child(widgets::empty(k, &icons::CHECK, title, detail, None));
    }
    let offset = offset_min();
    let time = now();
    let order: Vec<u32> = filtered.iter().map(|x| x.uid).collect();
    let items = logic::build_list_items(
        &filtered,
        m.conversations && m.active_search.is_empty(),
        &m.expanded,
        time,
        offset,
    );
    for item in items {
        list = list.child(match item {
            ListItem::Day(label) => heading(k, label),
            ListItem::Row(msg, info) => message_row(k, m, &msg, info, order.clone(), time, offset),
        });
    }
    list
}

fn message_row(
    k: &Kit,
    m: &State,
    msg: &MailMessageInfo,
    info: ThreadInfo,
    order: Vec<u32>,
    time: i64,
    offset: i64,
) -> El {
    let uid = msg.uid;
    let unread = is_unread(msg);
    let starred = is_starred(msg);
    let open = m.selected.as_ref().is_some_and(|s| s.uid == uid);
    let checked = m.selection.contains(uid);
    let sender = match sender_name(&msg.from) {
        name if name.trim().is_empty() => "(Unknown sender)".to_owned(),
        name => name,
    };
    let when = parse_mail_date(&msg.date)
        .map_or_else(|| msg.date.clone(), |ts| short_time_label(ts, time, offset));
    let subject = if msg.subject.is_empty() {
        "(No subject)".to_owned()
    } else {
        msg.subject.clone()
    };
    let font = if unread { k.ty.ui_medium } else { k.ty.ui };
    let line = |value: String, color| text(value).font(font).color(color).truncate();

    let mut top = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(line(sender.clone(), k.c.text_base).grow(1.0).min_w(0.0));
    if unread {
        top = top.child(
            text("Unread")
                .font(k.ty.small_medium)
                .color(k.c.text_accent),
        );
    }
    top = top.child(text(when).font(k.ty.small).color(k.c.text_faint));
    let mut second = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(line(subject.clone(), k.c.text_base).grow(1.0).min_w(0.0));
    if msg.has_attachments || !msg.attachments.is_empty() {
        second = second.child(widgets::icon(k, &icons::PAPERCLIP, 14.0).label("Has attachment"));
    }
    if starred {
        second = second.child(widgets::icon(k, &icons::STAR, 14.0).label("Starred"));
    }
    let mut body = col().grow(1.0).min_w(0.0).gap(2.0).child(top).child(second);
    if !m.compact && !msg.snippet.is_empty() {
        body = body.child(
            text(msg.snippet.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .w_full(),
        );
    }

    let toggle = Checkbox::new(checked)
        .on_toggle(move |s: &mut App| s.ui.mail.selection.toggle(uid))
        .build(k)
        .label(format!("Select message from {sender}"));
    let avatar = col()
        .w(28.0)
        .h(28.0)
        .items_center()
        .justify_center()
        .radius(14.0)
        .fill(k.c.layer_02)
        .child(
            text(initials(&msg.from))
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        );

    let press = row()
        .key(format!("mail-row-{uid}"))
        .grow(1.0)
        .min_w(0.0)
        .min_h(36.0)
        .gap(8.0)
        .padding(if m.compact { 4.0 } else { 8.0 })
        .radius(k.radius.md)
        .role("button")
        .label(format!(
            "{}{sender}: {subject}",
            if unread { "Unread. " } else { "" }
        ))
        .a11y_selected(open)
        .focusable(true)
        .hover_fill(k.c.hover)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let mods = tx.mods();
            if mods.ctrl || mods.cmd {
                s.ui.mail.selection.toggle(uid);
            } else if mods.shift {
                s.ui.mail.selection.extend_to(&order, uid);
            } else {
                actions::open_message(s, uid);
                tx.focus("mail-root", false);
            }
        })
        .child(avatar)
        .child(body);
    let press = if open {
        press.fill(k.c.layer_02)
    } else {
        press
    };
    let mut line = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .role("listitem")
        .child(
            el().pl(if info.is_child { 16.0 } else { 0.0 })
                .child(toggle),
        )
        .child(press);
    if info.count > 1 {
        let key = msg.thread_key.clone();
        line = line.child(
            Button::new(info.count.to_string())
                .help(if info.expanded {
                    "Hide the conversation"
                } else {
                    "Show the conversation"
                })
                .expanded(info.expanded)
                .on_press(move |s: &mut App| {
                    let open = &mut s.ui.mail.expanded;
                    if !open.remove(&key) {
                        open.insert(key.clone());
                    }
                })
                .build(k)
                .key(format!("mail-thread-{uid}")),
        );
    }
    line
}

// ------------------------------------------------- scheduled and snoozed ----

fn virtual_header(k: &Kit, title: &str, narrow: bool) -> El {
    let mut head = row().w_full().items_center().gap(4.0).padding(8.0);
    if narrow {
        head = head.child(folders_button(k));
    }
    head.child(
        text(title.to_owned())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .role("heading")
            .grow(1.0),
    )
    .child(
        IconButton::new(&icons::REFRESH)
            .label("Refresh messages")
            .help("Refresh")
            .on_press(actions::reload)
            .build(k),
    )
}

fn virtual_list(k: &Kit, m: &State, header: El, rows: El) -> El {
    let mut body = col().w_full().grow(1.0).min_h(0.0).child(header);
    if let Some(err) = &m.error {
        body = body.child(row().w_full().px(8.0).pb(8.0).child(widgets::failed(
            k,
            err,
            actions::reload,
        )));
    }
    body.child(widgets::scroll(k, "mail-rows", rows))
}

fn scheduled(k: &Kit, m: &State, narrow: bool) -> El {
    let mut rows = col().w_full().gap(1.0).px(4.0).pb(8.0).role("list");
    let offset = offset_min();
    if m.loading_list && m.scheduled.is_empty() {
        rows = rows.child(rune_kit::Skeleton::new().size(260.0, 16.0).build(k));
    } else if m.scheduled.is_empty() && m.error.is_none() {
        rows = rows.child(widgets::empty(
            k,
            &icons::SEND,
            "Nothing is scheduled.",
            "Use Send later in a new message to queue one.",
            Some(
                Button::new("New message")
                    .on_press(|s: &mut App| super::compose::start(s, Seed::empty()))
                    .build(k),
            ),
        ));
    }
    for item in &m.scheduled {
        let id = item.id.clone();
        let open = m.scheduled_open.as_deref() == Some(item.id.as_str());
        let to = if item.to.is_empty() {
            "(No recipients)".to_owned()
        } else {
            item.to.join(", ")
        };
        let subject = if item.subject.is_empty() {
            "(No subject)".to_owned()
        } else {
            item.subject.clone()
        };
        let status = match item.status.as_str() {
            "sent" => ("Sent", k.c.success.fg),
            "failed" => ("Failed", k.c.danger.fg),
            _ => ("Pending", k.c.text_muted),
        };
        let line = col()
            .key(format!("mail-sched-{}", item.id))
            .w_full()
            .min_h(36.0)
            .gap(2.0)
            .padding(8.0)
            .radius(k.radius.md)
            .role("button")
            .a11y_selected(open)
            .focusable(true)
            .hover_fill(k.c.hover)
            .on_press(move |s: &mut App| {
                s.ui.mail.scheduled_open = Some(id.clone());
                s.ui.mail.reschedule_open = false;
            })
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        text(to)
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(text(status.0).font(k.ty.small_medium).color(status.1)),
            )
            .child(
                text(subject)
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate()
                    .w_full(),
            )
            .child(
                text(full_date_label(item.send_at, offset))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
        rows = rows.child(if open { line.fill(k.c.layer_02) } else { line });
    }
    virtual_list(k, m, virtual_header(k, "Scheduled emails", narrow), rows)
}

fn snoozed(k: &Kit, m: &State, narrow: bool) -> El {
    let mut rows = col().w_full().gap(4.0).px(4.0).pb(8.0).role("list");
    let offset = offset_min();
    if m.loading_list && m.snoozed.is_empty() {
        rows = rows.child(rune_kit::Skeleton::new().size(260.0, 16.0).build(k));
    } else if m.snoozed.is_empty() && m.error.is_none() {
        rows = rows.child(widgets::empty(
            k,
            &icons::HISTORY,
            "No snoozed messages.",
            "Press z on a message to bring it back later.",
            None,
        ));
    }
    for item in &m.snoozed {
        let id = item.id.clone();
        rows = rows.child(
            col()
                .w_full()
                .gap(2.0)
                .padding(8.0)
                .role("listitem")
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            text(sender_name(&item.from_addr))
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            text(full_date_label(item.wake_at, offset))
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        ),
                )
                .child(
                    text(item.subject.clone())
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .truncate()
                        .w_full(),
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(format!("Returns to {} at that time", item.folder))
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            Button::new("Unsnooze")
                                .variant(ButtonVariant::Outline)
                                .on_press(move |s: &mut App| actions::unsnooze(s, &id))
                                .build(k)
                                .key(format!("mail-unsnooze-{}", item.id)),
                        ),
                )
                .child(el().w_full().h(1.0).mt(4.0).fill(k.c.border_weak)),
        );
    }
    virtual_list(k, m, virtual_header(k, "Snoozed", narrow), rows)
}
