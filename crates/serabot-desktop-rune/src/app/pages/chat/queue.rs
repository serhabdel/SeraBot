//! Messages waiting for the running reply to finish.

use rune::{El, Tx, col, row};
use rune_kit::{ButtonVariant, Kit, TextArea};
use serabot_desktop::chat_compose::QueuedMessage;
use serabot_desktop::session::ToastTone;

use super::helpers::{self, button, ghost_icon, line, para};
use super::{room, room_mut};
use crate::app::{App, icons};

pub fn panel(s: &App, k: &Kit) -> Option<El> {
    let items = s.session.queue.items();
    if items.is_empty() {
        return None;
    }
    let mut head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(line("Up next", k.ty.ui_medium, k.c.text_base))
        .child(line(items.len().to_string(), k.ty.small, k.c.text_muted));
    let pause = if s.session.queue.editing().is_some() {
        Some("Paused while you edit.")
    } else if s.session.queue_paused() {
        Some("Paused because the last turn failed. Use the bolt to send one now.")
    } else {
        None
    };
    if let Some(words) = pause {
        head = head.child(para(words, k.ty.small, k.c.warning.fg).grow(1.0));
    }
    let mut list = col()
        .key("queue")
        .role("list")
        .label("Messages waiting to be sent")
        .w_full()
        .gap(2.0)
        .child(head);
    let count = items.len();
    for (index, item) in items.iter().enumerate() {
        list = list.child(entry(s, k, item, index, count));
    }
    Some(list)
}

fn commit(s: &mut App) {
    let Some((id, edit)) = room_mut(s).queue_edit.take() else {
        return;
    };
    if let Err(refusal) = s.session.queue_commit_edit(id, &edit.text) {
        s.session.push_toast(ToastTone::Warn, refusal.message());
        room_mut(s).queue_edit = Some((id, edit));
    }
}

fn entry(s: &App, k: &Kit, item: &QueuedMessage, index: usize, count: usize) -> El {
    let id = item.id;
    let body = row().key(format!("queued-{id}")).role("listitem").w_full();
    if let Some((_, edit)) = room(s)
        .queue_edit
        .as_ref()
        .filter(|(editing, _)| *editing == id)
    {
        return body
            .items_center()
            .gap(8.0)
            .child(
                TextArea::new(edit)
                    .auto_grow(1, 5)
                    .width(None)
                    .label("Queued message")
                    .autofocus()
                    .on_edit(|s: &mut App| &mut room_mut(s).queue_edit.get_or_insert_default().1)
                    .on_submit(|s: &mut App, _: &mut Tx| commit(s))
                    .build(k)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(button(k, "Save", ButtonVariant::Neutral, commit))
            .child(button(k, "Cancel", ButtonVariant::Ghost, |s| {
                room_mut(s).queue_edit = None;
                s.session.queue_cancel_edit();
            }));
    }
    let mut facts = Vec::new();
    if let Some(target) = &item.target {
        facts.push(format!("to {}", s.session.bot_display_name(target)));
    }
    match item.attachments.len() {
        0 => {}
        1 => facts.push("1 file".to_owned()),
        n => facts.push(format!("{n} files")),
    }
    if item.steer {
        facts.push("sent next".to_owned());
    }
    let mut out = body
        .min_h(36.0)
        .items_center()
        .gap(4.0)
        .child(line(helpers::preview(&item.text, 160), k.ty.ui, k.c.text_base).grow(1.0));
    if !facts.is_empty() {
        out = out.child(line(facts.join(" · "), k.ty.small, k.c.text_muted));
    }
    if index > 0 {
        out = out.child(ghost_icon(k, &icons::CHEVRON_UP, "Move up", move |s| {
            s.session.queue_move(id, true);
        }));
    }
    if index + 1 < count {
        out = out.child(ghost_icon(k, &icons::CHEVRON_DOWN, "Move down", move |s| {
            s.session.queue_move(id, false);
        }));
    }
    out.child(ghost_icon(
        k,
        &icons::EDIT,
        "Edit queued message",
        move |s| {
            if let Some(text) = s.session.queue_begin_edit(id) {
                room_mut(s).queue_edit = Some((id, rune::TextEdit::new(text)));
            }
        },
    ))
    .child(
        ghost_icon(
            k,
            &icons::BOLT,
            "Stop the reply and send this now",
            move |s| s.session.queue_steer(id),
        )
        .key(format!("steer-{id}")),
    )
    .child(
        ghost_icon(k, &icons::TRASH, "Remove from the queue", move |s| {
            s.session.queue_delete(id);
        })
        .key(format!("unqueue-{id}")),
    )
}
