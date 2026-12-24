//! Loading and message actions: optimistic flag changes that roll back on
//! failure, archive, delete and move that wait a few seconds so they can be
//! undone, snooze, and the Undo bar. Ported from `ui_mail_actions.rs`.

use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, Tx};
use serabot_desktop::mail_view::{MailKey, map_key, snooze_presets, special_folder};
use serabot_desktop::session::ToastTone;
use serabot_desktop::{ApiClient, ApiError, MailMessageInfo, ScheduledMailItem};

use super::jobs::{call, call_later};
use super::logic::{
    Seed, filter_messages, is_starred, is_unread, own_address_of, toggle_flag_local,
    update_message_flags_in_list,
};
use super::{SCHEDULED, SNOOZED, State, compose, now};
use crate::app::App;

/// How long archive, delete and move wait before they reach the server.
pub const DEFER: Duration = Duration::from_secs(6);
/// How long a finished action keeps its Undo button.
pub const TOAST: Duration = Duration::from_secs(6);
pub const LIMIT: u32 = 50;

/// A move or delete that has left the list but not yet the server.
pub struct Pending {
    pub id: u64,
    pub rows: Vec<MailMessageInfo>,
    pub account: Option<String>,
    pub folder: String,
    ctl: Sender<bool>,
}

#[derive(Clone)]
pub enum UndoKind {
    Deferred {
        id: u64,
    },
    Send {
        scheduled_id: String,
    },
    Snooze {
        rows: Vec<MailMessageInfo>,
        account: Option<String>,
        folder: String,
    },
    Flags {
        prev: Vec<(u32, Vec<String>)>,
        account: Option<String>,
        folder: String,
    },
}

pub struct UndoEntry {
    pub label: String,
    pub kind: UndoKind,
    pub until: Instant,
}

pub fn text_err(err: ApiError) -> String {
    err.to_string()
}

pub fn ok(app: &mut App, message: impl Into<String>) {
    app.session.push_toast(ToastTone::Ok, message.into());
}

pub fn warn(app: &mut App, message: impl Into<String>) {
    app.session.push_toast(ToastTone::Error, message.into());
}

// ------------------------------------------------------------- loading ----

/// Checks the mailbox connection, then loads what is on screen.
pub fn enter(app: &mut App) {
    call(
        app,
        "mail_status",
        |c| c.mail_status().map_err(text_err),
        |app, res, _| match res {
            Ok(status) => {
                let m = &mut app.ui.mail;
                let has_any = status.connected || !status.accounts.is_empty();
                let known = match &m.account {
                    Some(a) => status.accounts.iter().any(|s| &s.account == a),
                    None => status.connected,
                };
                if !known {
                    m.account = if !status.connected {
                        status.accounts.first().map(|a| a.account.clone())
                    } else {
                        None
                    };
                }
                m.status = Some(status);
                m.status_error = None;
                if has_any {
                    reload(app);
                    call(
                        app,
                        "mail_saved_searches",
                        |c| c.mail_saved_searches().map_err(text_err),
                        |app, res, _| {
                            if let Ok(list) = res {
                                app.ui.mail.saved = list;
                            }
                        },
                    );
                }
            }
            Err(err) => app.ui.mail.status_error = Some(err),
        },
    );
}

/// Reloads the current folder or search. Settles any pending Undo first so a
/// deferred move cannot reappear in the new list.
pub fn reload(app: &mut App) {
    settle(app);
    let m = &mut app.ui.mail;
    m.selection.clear();
    if m.folder == SCHEDULED {
        return load_scheduled(app);
    }
    if m.folder == SNOOZED {
        return load_snoozed(app);
    }
    m.loading_list = true;
    m.error = None;
    m.selected = None;
    m.loading_reader = false;
    m.generation += 1;
    let generation = m.generation;
    let (account, folder) = (m.account.clone(), m.folder.clone());
    let query = m.active_search.trim().to_owned();
    // The `mail_messages` job's answer: the folder list and the message list.
    type FoldersAndMessages = (Option<Vec<String>>, Result<Vec<MailMessageInfo>, String>);
    call(
        app,
        "mail_messages",
        move |c| {
            let folders = c.mail_folders(account.as_deref()).ok();
            let list = if query.is_empty() {
                c.mail_messages(account.as_deref(), &folder, LIMIT)
            } else {
                c.mail_search(account.as_deref(), &folder, &query, LIMIT)
            };
            Ok((folders, list.map_err(text_err)))
        },
        move |app, res: Result<FoldersAndMessages, _>, _| {
            let m = &mut app.ui.mail;
            if m.generation != generation {
                return;
            }
            m.loading_list = false;
            let (folders, list) = match res {
                Ok(pair) => pair,
                Err(err) => (None, Err(err)),
            };
            if let Some(mut folders) = folders {
                if !folders.iter().any(|f| f.eq_ignore_ascii_case("INBOX")) {
                    folders.insert(0, "INBOX".to_owned());
                }
                m.folders = folders;
            }
            match list {
                Ok(list) => m.messages = list,
                Err(err) => {
                    m.messages.clear();
                    m.error = Some(err);
                }
            }
        },
    );
}

pub fn load_scheduled(app: &mut App) {
    let m = &mut app.ui.mail;
    m.loading_list = true;
    m.error = None;
    m.scheduled_open = None;
    m.reschedule_open = false;
    let account = m.account.clone();
    call(
        app,
        "mail_list_scheduled",
        move |c| c.mail_list_scheduled(account.as_deref()).map_err(text_err),
        |app, res: Result<Vec<ScheduledMailItem>, String>, _| {
            let m = &mut app.ui.mail;
            m.loading_list = false;
            match res {
                Ok(list) => m.scheduled = list,
                Err(err) => m.error = Some(err),
            }
        },
    );
}

pub fn load_snoozed(app: &mut App) {
    let m = &mut app.ui.mail;
    m.loading_list = true;
    m.error = None;
    let account = m.account.clone();
    call(
        app,
        "mail_list_snoozed",
        move |c| c.mail_list_snoozed(account.as_deref()).map_err(text_err),
        |app, res, _| {
            let m = &mut app.ui.mail;
            m.loading_list = false;
            match res {
                Ok(list) => m.snoozed = list,
                Err(err) => m.error = Some(err),
            }
        },
    );
}

pub fn open_folder(app: &mut App, folder: String) {
    settle(app);
    let m = &mut app.ui.mail;
    m.folder = folder;
    m.show_folders = false;
    m.selected = None;
    m.scheduled_open = None;
    reload(app);
}

pub fn switch_account(app: &mut App, account: Option<String>) {
    // Pending moves belong to the old mailbox; send them before leaving it.
    settle(app);
    let m = &mut app.ui.mail;
    m.account = account;
    m.folder = "INBOX".to_owned();
    m.folders = vec!["INBOX".to_owned()];
    m.messages.clear();
    m.search = rune::TextEdit::default();
    m.active_search.clear();
    m.show_folders = false;
    reload(app);
}

pub fn submit_search(app: &mut App, query: String) {
    let m = &mut app.ui.mail;
    m.search = rune::TextEdit::new(query.clone());
    m.active_search = query.trim().to_owned();
    if m.folder == SCHEDULED || m.folder == SNOOZED {
        m.folder = "INBOX".to_owned();
    }
    m.show_folders = false;
    reload(app);
}

pub fn save_search(app: &mut App) {
    let query = app.ui.mail.active_search.trim().to_owned();
    if query.is_empty() {
        return;
    }
    let name: String = query.chars().take(40).collect();
    call(
        app,
        "mail_create_saved_search",
        move |c| c.mail_create_saved_search(&name, &query).map_err(text_err),
        |app, res, _| match res {
            Ok(saved) => {
                app.ui.mail.saved.push(saved);
                ok(app, "Search saved.");
            }
            Err(err) => warn(app, format!("Could not save the search: {err}")),
        },
    );
}

pub fn delete_saved_search(app: &mut App, id: String) {
    let removed = id.clone();
    call(
        app,
        "mail_delete_saved_search",
        move |c| c.mail_delete_saved_search(&id).map_err(text_err),
        move |app, res, _| match res {
            Ok(()) => app.ui.mail.saved.retain(|s| s.id != removed),
            Err(err) => warn(app, format!("Could not remove the saved search: {err}")),
        },
    );
}

/// Opens a message in the reader and marks it read. Remote content is never
/// requested.
pub fn open_message(app: &mut App, uid: u32) {
    let m = &mut app.ui.mail;
    m.ask_open = false;
    m.move_open = false;
    m.unsubscribe_confirm = false;
    m.loading_reader = true;
    m.opening = Some(uid);
    m.error = None;
    let generation = m.generation;
    let (account, folder) = (m.account.clone(), m.folder.clone());
    let (acct, fold) = (account.clone(), folder.clone());
    call(
        app,
        "mail_message",
        move |c| {
            c.mail_message_with_options(acct.as_deref(), &fold, uid, false)
                .map_err(text_err)
        },
        move |app, res, _| {
            let m = &mut app.ui.mail;
            if m.generation != generation || m.opening != Some(uid) {
                return;
            }
            m.loading_reader = false;
            let mut msg = match res {
                Ok(msg) => msg,
                Err(err) => {
                    m.error = Some(err);
                    return;
                }
            };
            let was_unread = is_unread(&msg);
            if was_unread {
                toggle_flag_local(&mut msg, "\\Seen", true);
                update_message_flags_in_list(&mut m.messages, uid, "\\Seen", true);
            }
            m.selected = Some(msg);
            if was_unread {
                call(
                    app,
                    "mail_flag",
                    move |c| {
                        c.mail_flag(account.as_deref(), &folder, uid, Some(true), None)
                            .map_err(text_err)
                    },
                    |_, _: Result<(), String>, _| {},
                );
            }
        },
    );
}

// ------------------------------------------------------------- actions ----

/// Removes rows from the list and clears anything that pointed at them.
pub fn remove_rows(m: &mut State, uids: &[u32]) -> Vec<MailMessageInfo> {
    let removed: Vec<MailMessageInfo> = m
        .messages
        .iter()
        .filter(|row| uids.contains(&row.uid))
        .cloned()
        .collect();
    m.messages.retain(|row| !uids.contains(&row.uid));
    if m.selected.as_ref().is_some_and(|s| uids.contains(&s.uid)) {
        m.selected = None;
    }
    let order: Vec<u32> = m.messages.iter().map(|row| row.uid).collect();
    m.selection.retain_in(&order);
    removed
}

/// Puts rows back (newest first) when the same list is still open.
pub fn restore_rows(
    m: &mut State,
    rows: Vec<MailMessageInfo>,
    account: &Option<String>,
    folder: &str,
) {
    if m.account != *account || m.folder != folder {
        return;
    }
    for row in rows {
        if !m.messages.iter().any(|existing| existing.uid == row.uid) {
            m.messages.push(row);
        }
    }
    m.messages.sort_by_key(|row| std::cmp::Reverse(row.uid));
}

/// Settles the current Undo entry now: a deferred move or delete goes out.
pub fn settle(app: &mut App) {
    let m = &mut app.ui.mail;
    m.undo = None;
    if let Some(pending) = m.pending.take() {
        let _ = pending.ctl.send(false);
    }
}

fn push_undo(app: &mut App, label: String, kind: UndoKind, ttl: Duration) {
    app.ui.mail.undo = Some(UndoEntry {
        label,
        kind,
        until: Instant::now() + ttl,
    });
}

/// An Undo bar for something that already happened (flags, snooze, send).
pub fn announce(app: &mut App, label: String, kind: UndoKind, ttl: Duration) {
    settle(app);
    push_undo(app, label, kind, ttl);
}

pub fn run_undo(app: &mut App) {
    let Some(entry) = app.ui.mail.undo.take() else {
        return;
    };
    match entry.kind {
        UndoKind::Deferred { id } => {
            let m = &mut app.ui.mail;
            if m.pending.as_ref().is_some_and(|p| p.id == id)
                && let Some(p) = m.pending.take()
            {
                let _ = p.ctl.send(true);
                restore_rows(m, p.rows, &p.account, &p.folder);
            }
        }
        UndoKind::Send { scheduled_id } => call(
            app,
            "mail_cancel_scheduled",
            move |c| c.mail_cancel_scheduled(&scheduled_id).map_err(text_err),
            |app, res, _| match res {
                Ok(()) => ok(app, "Sending cancelled. Nothing was sent."),
                Err(_) => warn(app, "Too late to cancel: the message was already sent."),
            },
        ),
        UndoKind::Snooze {
            rows,
            account,
            folder,
        } => {
            let uids: Vec<u32> = rows.iter().map(|r| r.uid).collect();
            restore_rows(&mut app.ui.mail, rows, &account, &folder);
            call(
                app,
                "mail_unsnooze",
                move |c| {
                    for uid in &uids {
                        c.mail_unsnooze(account.as_deref(), &folder, *uid)
                            .map_err(text_err)?;
                    }
                    Ok(())
                },
                |app, res: Result<(), String>, _| {
                    if let Err(err) = res {
                        warn(app, format!("Could not undo the snooze: {err}"));
                    }
                },
            );
        }
        UndoKind::Flags {
            prev,
            account,
            folder,
        } => {
            put_flags(&mut app.ui.mail, &prev);
            let has = |flags: &[String], name: &str| {
                flags
                    .iter()
                    .any(|f| f.trim_start_matches('\\').eq_ignore_ascii_case(name))
            };
            call(
                app,
                "mail_flag",
                move |c| {
                    for (uid, flags) in &prev {
                        c.mail_flag(
                            account.as_deref(),
                            &folder,
                            *uid,
                            Some(has(flags, "Seen")),
                            Some(has(flags, "Flagged")),
                        )
                        .map_err(text_err)?;
                    }
                    Ok(())
                },
                |app, res: Result<(), String>, _| {
                    if let Err(err) = res {
                        warn(app, format!("Could not undo: {err}"));
                    }
                },
            );
        }
    }
}

fn put_flags(m: &mut State, prev: &[(u32, Vec<String>)]) {
    for (uid, flags) in prev {
        if let Some(row) = m.messages.iter_mut().find(|r| r.uid == *uid) {
            row.flags = flags.clone();
        }
        if let Some(open) = m.selected.as_mut()
            && open.uid == *uid
        {
            open.flags = flags.clone();
        }
    }
}

/// Changes read and/or star on several messages. The list updates at once and
/// a failure puts the old flags back. `undo_label` adds an Undo bar.
pub fn set_flags(
    app: &mut App,
    uids: Vec<u32>,
    seen: Option<bool>,
    flagged: Option<bool>,
    undo_label: Option<&str>,
) {
    if uids.is_empty() {
        return;
    }
    let m = &mut app.ui.mail;
    let prev: Vec<(u32, Vec<String>)> = m
        .messages
        .iter()
        .filter(|r| uids.contains(&r.uid))
        .map(|r| (r.uid, r.flags.clone()))
        .collect();
    for uid in &uids {
        for (flag, value) in [("\\Seen", seen), ("\\Flagged", flagged)] {
            let Some(on) = value else { continue };
            update_message_flags_in_list(&mut m.messages, *uid, flag, on);
            if let Some(open) = m.selected.as_mut()
                && open.uid == *uid
            {
                toggle_flag_local(open, flag, on);
            }
        }
    }
    let (account, folder) = (m.account.clone(), m.folder.clone());
    if let Some(label) = undo_label {
        let kind = UndoKind::Flags {
            prev: prev.clone(),
            account: account.clone(),
            folder: folder.clone(),
        };
        announce(app, label.to_owned(), kind, TOAST);
    }
    call(
        app,
        "mail_flag",
        move |c| {
            for uid in &uids {
                c.mail_flag(account.as_deref(), &folder, *uid, seen, flagged)
                    .map_err(text_err)?;
            }
            Ok(())
        },
        move |app, res: Result<(), String>, _| {
            if let Err(err) = res {
                put_flags(&mut app.ui.mail, &prev);
                warn(app, format!("Could not update messages: {err}"));
            }
        },
    );
}

/// Archive, move or delete. The rows leave the list now and reach the server
/// after [`DEFER`] unless the member presses Undo. `dest` `None` deletes.
pub fn defer_remove(app: &mut App, uids: Vec<u32>, dest: Option<String>, label: String) {
    if uids.is_empty() {
        return;
    }
    // An older pending action goes first so the two cannot be re-ordered.
    settle(app);
    let m = &mut app.ui.mail;
    let (account, folder) = (m.account.clone(), m.folder.clone());
    let rows = remove_rows(m, &uids);
    if rows.is_empty() {
        return;
    }
    m.defer_seq += 1;
    let id = m.defer_seq;
    let (ctl, wait) = channel();
    m.pending = Some(Pending {
        id,
        rows: rows.clone(),
        account: account.clone(),
        folder: folder.clone(),
        ctl,
    });
    push_undo(app, label, UndoKind::Deferred { id }, DEFER);
    let ids: Vec<u32> = rows.iter().map(|r| r.uid).collect();
    let verb = if dest.is_some() { "Move" } else { "Delete" };
    let (acct, fold) = (account.clone(), folder.clone());
    call_later(
        app,
        if dest.is_some() {
            "mail_move"
        } else {
            "mail_delete"
        },
        wait,
        DEFER,
        move |c: &ApiClient| {
            for uid in &ids {
                match &dest {
                    Some(dest) => c.mail_move(acct.as_deref(), &fold, *uid, dest),
                    None => c.mail_delete(acct.as_deref(), &fold, *uid),
                }
                .map_err(text_err)?;
            }
            Ok(())
        },
        move |app, res: Result<(), String>, _| {
            let m = &mut app.ui.mail;
            if m.pending.as_ref().is_some_and(|p| p.id == id) {
                m.pending = None;
            }
            if let Err(err) = res {
                restore_rows(m, rows, &account, &folder);
                warn(app, format!("{verb} failed: {err}"));
            }
        },
    );
}

pub fn archive(app: &mut App, uids: Vec<u32>) {
    if uids.is_empty() {
        return;
    }
    let m = &app.ui.mail;
    let Some(dest) =
        special_folder(&m.folders, &["archive", "archives", "all mail"]).map(str::to_owned)
    else {
        return warn(
            app,
            "This mailbox has no Archive folder. Use Move to pick one.",
        );
    };
    if dest.eq_ignore_ascii_case(&m.folder) {
        return ok(app, "Those messages are already in Archive.");
    }
    let label = if uids.len() == 1 {
        "Archived".to_owned()
    } else {
        format!("Archived {} messages", uids.len())
    };
    defer_remove(app, uids, Some(dest), label);
}

/// Moves to Trash, or deletes for good when already in Trash or the mailbox
/// has none. Either way the Undo window applies.
pub fn delete(app: &mut App, uids: Vec<u32>) {
    if uids.is_empty() {
        return;
    }
    let m = &app.ui.mail;
    let trash = special_folder(
        &m.folders,
        &[
            "trash",
            "deleted",
            "deleted items",
            "deleted messages",
            "bin",
        ],
    )
    .map(str::to_owned);
    let count = uids.len();
    match trash {
        Some(dest) if !dest.eq_ignore_ascii_case(&m.folder) => {
            let label = if count == 1 {
                "Moved to Trash".to_owned()
            } else {
                format!("Moved {count} messages to Trash")
            };
            defer_remove(app, uids, Some(dest), label);
        }
        _ => {
            let label = if count == 1 {
                "Deleted for good".to_owned()
            } else {
                format!("Deleted {count} messages for good")
            };
            defer_remove(app, uids, None, label);
        }
    }
}

/// Hides messages until `wake_at`; they come back if the server refuses.
pub fn snooze(app: &mut App, uids: Vec<u32>, wake_at: i64, until: String) {
    if uids.is_empty() {
        return;
    }
    settle(app);
    let m = &mut app.ui.mail;
    m.snooze_for = None;
    let (account, folder) = (m.account.clone(), m.folder.clone());
    let rows = remove_rows(m, &uids);
    if rows.is_empty() {
        return;
    }
    let jobs: Vec<(u32, String, String)> = rows
        .iter()
        .map(|r| (r.uid, r.subject.clone(), r.from.clone()))
        .collect();
    let (acct, fold) = (account.clone(), folder.clone());
    call(
        app,
        "mail_snooze",
        move |c| {
            for (uid, subject, from) in &jobs {
                c.mail_snooze(acct.as_deref(), &fold, *uid, wake_at, subject, from)
                    .map_err(text_err)?;
            }
            Ok(())
        },
        move |app, res: Result<(), String>, _| match res {
            Ok(()) => {
                let label = if rows.len() == 1 {
                    format!("Snoozed until {until}")
                } else {
                    format!("Snoozed {} messages until {until}", rows.len())
                };
                let kind = UndoKind::Snooze {
                    rows,
                    account,
                    folder,
                };
                announce(app, label, kind, TOAST);
            }
            Err(err) => {
                restore_rows(&mut app.ui.mail, rows, &account, &folder);
                warn(app, format!("Snooze failed: {err}"));
            }
        },
    );
}

pub fn unsnooze(app: &mut App, id: &str) {
    let m = &app.ui.mail;
    let Some(item) = m.snoozed.iter().find(|s| s.id == id).cloned() else {
        return;
    };
    let account = m.account.clone();
    let id = item.id.clone();
    call(
        app,
        "mail_unsnooze",
        move |c| {
            c.mail_unsnooze(account.as_deref(), &item.folder, item.uid)
                .map_err(text_err)
        },
        move |app, res: Result<(), String>, _| match res {
            Ok(()) => {
                app.ui.mail.snoozed.retain(|s| s.id != id);
                ok(app, "Back in your folder.");
            }
            Err(err) => warn(app, format!("Could not unsnooze: {err}")),
        },
    );
}

pub fn send_now(app: &mut App, id: String) {
    settle(app);
    call(
        app,
        "mail_send_now",
        move |c| c.mail_send_now(&id).map_err(text_err),
        |app, res, _| match res {
            Ok(()) => ok(app, "Sending email now\u{2026}"),
            Err(err) => warn(app, err),
        },
    );
}

pub fn reschedule(app: &mut App, id: String, send_at: i64) {
    app.ui.mail.reschedule_open = false;
    let row = id.clone();
    call(
        app,
        "mail_reschedule",
        move |c| c.mail_reschedule(&id, send_at).map_err(text_err),
        move |app, res, _| match res {
            Ok(()) => {
                for item in app.ui.mail.scheduled.iter_mut() {
                    if item.id == row {
                        item.send_at = send_at;
                    }
                }
                ok(app, "Email rescheduled.");
            }
            Err(err) => warn(app, format!("Reschedule failed: {err}")),
        },
    );
}

pub fn cancel_scheduled(app: &mut App, id: String) {
    let row = id.clone();
    call(
        app,
        "mail_cancel_scheduled",
        move |c| c.mail_cancel_scheduled(&id).map_err(text_err),
        move |app, res, _| match res {
            Ok(()) => {
                let m = &mut app.ui.mail;
                m.scheduled.retain(|s| s.id != row);
                if m.scheduled_open.as_deref() == Some(row.as_str()) {
                    m.scheduled_open = None;
                }
                ok(app, "Scheduled email canceled.");
            }
            Err(err) => warn(app, format!("Cancel failed: {err}")),
        },
    );
}

pub fn unsubscribe(app: &mut App, mailto: String) {
    app.ui.mail.unsubscribe_confirm = false;
    let account = app.ui.mail.account.clone();
    call(
        app,
        "mail_unsubscribe",
        move |c| {
            c.mail_unsubscribe(account.as_deref(), &mailto)
                .map_err(text_err)
        },
        |app, res: Result<(), String>, _| match res {
            Ok(()) => ok(app, "Unsubscribe request sent."),
            Err(err) => warn(app, format!("Could not unsubscribe: {err}")),
        },
    );
}

pub fn save_attachment_to_library(app: &mut App, uid: u32, index: usize, name: String) {
    let (account, folder) = (app.ui.mail.account.clone(), app.ui.mail.folder.clone());
    call(
        app,
        "mail_save_attachment_to_library",
        move |c| {
            c.mail_save_attachment_to_library(account.as_deref(), &folder, uid, index)
                .map(drop)
                .map_err(text_err)
        },
        move |app, res: Result<(), String>, _| match res {
            Ok(()) => ok(app, format!("Saved {name} to Library.")),
            Err(err) => warn(app, format!("Could not save to Library: {err}")),
        },
    );
}

/// Asks where to save, then downloads there.
pub fn save_attachment_to_disk(app: &mut App, tx: &mut Tx, uid: u32, index: usize, name: String) {
    let (account, folder) = (app.ui.mail.account.clone(), app.ui.mail.folder.clone());
    let file_name = name.rsplit(['/', '\\']).next().unwrap_or("attachment");
    let options = rune::FileDialogOptions {
        title: "Save attachment".to_owned(),
        file_name: Some(file_name.to_owned()),
        ..Default::default()
    };
    tx.save_file(options, move |app: &mut App, choice, _| match choice {
        Ok(Some(path)) => call(
            app,
            "mail_attachment_bytes",
            move |c| {
                let bytes = c
                    .mail_attachment_bytes(account.as_deref(), &folder, uid, index)
                    .map_err(|e| format!("Download failed: {e}"))?;
                std::fs::write(&path, bytes).map_err(|e| format!("Could not write file: {e}"))?;
                Ok(path.display().to_string())
            },
            |app, res: Result<String, String>, _| match res {
                Ok(path) => ok(app, format!("Saved to {path}")),
                Err(err) => warn(app, err),
            },
        ),
        Ok(None) => {}
        Err(err) => warn(app, err.to_string()),
    });
}

/// Opens a chat with the message filled in. Nothing is sent from here.
pub fn ask_bot(app: &mut App, instruction: &str) {
    let m = &app.ui.mail;
    let Some(msg) = &m.selected else {
        return;
    };
    let prompt = format!(
        "{instruction}\n\n{}",
        super::logic::format_ask_bot_prompt(m.account.as_deref(), &m.folder, msg)
    );
    app.session.replace_composer(prompt);
    app.session
        .open_section(serabot_desktop::session::Section::Chat);
}

// ----------------------------------------------------------- selection ----

/// Uids of the rows on screen, in order.
pub fn visible_uids(m: &State) -> Vec<u32> {
    filter_messages(&m.messages, m.filter)
        .iter()
        .map(|row| row.uid)
        .collect()
}

/// The checked rows, or the open one.
fn targets(m: &State) -> Vec<u32> {
    let checked = m.selection.uids();
    if checked.is_empty() {
        m.selected.iter().map(|s| s.uid).collect()
    } else {
        checked
    }
}

pub fn open_snooze(app: &mut App, uids: Vec<u32>) {
    if !uids.is_empty() {
        app.ui.mail.snooze_custom = rune::TextEdit::default();
        app.ui.mail.snooze_for = Some(uids);
    }
}

pub fn snooze_choices(offset_min: i64) -> Vec<(&'static str, i64)> {
    snooze_presets(now(), offset_min)
}

// ------------------------------------------------------------ keyboard ----

fn mail_key(event: &KeyEvent, typing: bool) -> Option<MailKey> {
    let (name, ctrl) = match &event.key {
        Key::Text(t) => (t.clone(), false),
        Key::Command(c) => (c.to_string(), true),
        Key::Enter => ("Enter".to_owned(), false),
        Key::Escape => ("Escape".to_owned(), false),
        Key::Delete => ("Delete".to_owned(), false),
        Key::Up => ("ArrowUp".to_owned(), false),
        Key::Down => ("ArrowDown".to_owned(), false),
        _ => return None,
    };
    map_key(
        &name,
        event.mods.shift,
        ctrl || event.mods.cmd,
        event.mods.alt,
        typing,
    )
}

/// Runs a mail shortcut. `typing` is true while focus is in a text field.
pub fn on_key(app: &mut App, event: &KeyEvent, typing: bool, tx: &mut Tx) -> bool {
    let m = &app.ui.mail;
    if m.compose.is_some() || m.sheet.is_some() {
        return false;
    }
    let Some(key) = mail_key(event, typing) else {
        return false;
    };
    // Return on a focused button presses that button.
    if key == MailKey::OpenMessage && m.selected.is_some() {
        return false;
    }
    let visible = visible_uids(m);
    let open = m.selected.clone();
    let open_uid = open.as_ref().map(|s| s.uid);
    let targets = targets(m);
    match key {
        MailKey::NextMessage | MailKey::PrevMessage => {
            let at = open_uid.and_then(|u| visible.iter().position(|v| *v == u));
            let next = match (key, at) {
                (MailKey::NextMessage, Some(i)) => visible.get(i + 1),
                (MailKey::PrevMessage, Some(i)) => i.checked_sub(1).and_then(|p| visible.get(p)),
                _ => visible.first(),
            };
            if let Some(uid) = next.copied() {
                open_message(app, uid);
            }
        }
        MailKey::OpenMessage => match visible.first() {
            Some(uid) => open_message(app, *uid),
            None => return false,
        },
        MailKey::Compose => compose::start(app, Seed::empty()),
        MailKey::Reply | MailKey::ReplyAll | MailKey::Forward => {
            if let Some(msg) = &open {
                let m = &app.ui.mail;
                let seed = match key {
                    MailKey::Reply => Seed::reply_to(msg),
                    MailKey::Forward => Seed::forward_of(msg),
                    _ => Seed::reply_all(msg, &own_address_of(&m.status, &m.account)),
                };
                compose::start(app, seed);
            }
        }
        MailKey::Archive => archive(app, targets),
        MailKey::Delete => delete(app, targets),
        MailKey::ToggleStar => {
            if let Some(msg) = &open {
                set_flags(app, targets, None, Some(!is_starred(msg)), None);
            }
        }
        MailKey::ToggleRead => {
            if let Some(msg) = &open {
                set_flags(app, targets, Some(is_unread(msg)), None, None);
            }
        }
        MailKey::Snooze => open_snooze(app, targets),
        MailKey::SelectToggle => {
            if let Some(uid) = open_uid {
                app.ui.mail.selection.toggle(uid);
            }
        }
        MailKey::SelectAll => app.ui.mail.selection.select_all(&visible),
        MailKey::FocusSearch => tx.focus("mail-in-search", true),
        MailKey::Undo => run_undo(app),
        MailKey::Escape => {
            let m = &mut app.ui.mail;
            if !m.selection.is_empty() {
                m.selection.clear();
            } else if m.ask_open || m.move_open || m.search_help || m.show_folders {
                m.ask_open = false;
                m.move_open = false;
                m.search_help = false;
                m.show_folders = false;
            } else {
                return false;
            }
        }
        MailKey::Help => app.ui.mail.sheet = Some(super::Sheet::Shortcuts),
        MailKey::GoInbox => open_folder(app, "INBOX".to_owned()),
    }
    true
}
