//! One message: who said it, what it says, what came with it, and what can be done with it.

use rune::{El, Icon, Tx, col, row};
use rune_kit::{BadgeVariant, Button, ButtonVariant, IconButton, IconButtonVariant, Kit};
use serabot_desktop::chat_compose;

use super::helpers::{self, line, para};
use super::rows::{self, MsgRow};
use super::{composer, files, live, md, room, room_mut};
use crate::app::{App, avatars, icons};

/// Widest a person's own message gets, so it reads as a reply and not as a page.
const OWN_WIDTH: f32 = 560.0;

pub fn view(s: &App, k: &Kit, message: &MsgRow) -> El {
    let state = &s.session.state;
    let running = state.task.as_ref().is_some_and(|t| !t.status.terminal());
    // Only the newest reply can still be growing.
    let streaming = running
        && message.last_reply
        && state
            .messages
            .last()
            .is_some_and(|last| last.id == message.id);
    let needle = room(s)
        .find
        .as_ref()
        .map(|find| find.query.text.trim().to_lowercase())
        .filter(|needle| helpers::matches_find(&message.haystack, needle))
        .unwrap_or_default();
    let mut body = col().w_full().gap(6.0).hover_group();
    if let Some(day) = &message.day {
        body = body.child(day_line(k, day));
    }
    if message.leads {
        body = body.child(speaker(s, k, message));
    }
    if message.user {
        body = body.child(
            row().w_full().justify_end().child(
                col()
                    .max_w(OWN_WIDTH)
                    .px(14.0)
                    .py(10.0)
                    .radius(k.radius.lg)
                    .fill(k.c.layer_02)
                    .child(md::view(
                        s,
                        k,
                        &message.id,
                        &message.content,
                        false,
                        &needle,
                    )),
            ),
        );
        if !message.files.is_empty() {
            body = body.child(row().w_full().justify_end().child(files::attached(
                s,
                k,
                &message.files,
            )));
        }
    } else {
        if let Some(trace) = message
            .turn
            .as_deref()
            .and_then(|turn| live::trace(s, k, turn, &message.id))
        {
            body = body.child(trace);
        }
        if !message.content.trim().is_empty() {
            body = body.child(md::view(
                s,
                k,
                &message.id,
                &message.content,
                streaming,
                &needle,
            ));
        }
        if !message.media.is_empty() {
            body = body.child(files::made(s, k, &message.media));
        }
    }
    if streaming || message.content.trim().is_empty() {
        return body;
    }
    body.child(actions(s, k, message))
}

/// A date between two messages.
fn day_line(k: &Kit, day: &str) -> El {
    row().w_full().justify_center().pt(12.0).pb(4.0).child(line(
        day.to_owned(),
        k.ty.small_medium,
        k.c.text_muted,
    ))
}

fn speaker(s: &App, k: &Kit, message: &MsgRow) -> El {
    let stamp = line(message.stamp.clone(), k.ty.small, k.c.text_faint);
    if message.user {
        return row().w_full().justify_end().pt(8.0).child(stamp);
    }
    let bot = message
        .bot
        .as_deref()
        .and_then(|id| s.session.state.listed_bots.iter().find(|bot| bot.id == id));
    let avatar = match &message.bot {
        Some(bot) => avatars::bot(s, k, bot, &message.avatar, 24.0),
        None => helpers::avatar(k, &message.avatar, 24.0),
    };
    let mut head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .pt(8.0)
        .child(avatar)
        .child(line(message.speaker.clone(), k.ty.ui_medium, k.c.text_base))
        .child(stamp);
    if bot.is_some_and(|bot| !bot.live) {
        head = head.child(helpers::badge(k, "Not live", BadgeVariant::Warning));
    }
    head
}

fn action(
    k: &Kit,
    icon: &'static Icon,
    label: &str,
    on_press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    IconButton::new(icon)
        .label(label.to_owned())
        .help(label.to_owned())
        .variant(IconButtonVariant::Ghost)
        .side(28.0)
        .on_press(on_press)
        .build(k)
}

fn done(k: &Kit, label: &str) -> El {
    row()
        .role("status")
        .items_center()
        .gap(4.0)
        .px(6.0)
        .child(rune::icon(&icons::CHECK, 14.0).color(k.c.success.fg))
        .child(line(label.to_owned(), k.ty.small, k.c.text_muted))
}

/// What can be done with a message. Quiet until the pointer is on it; the newest reply
/// always shows them.
fn actions(s: &App, k: &Kit, message: &MsgRow) -> El {
    let accepts = s.session.conversation_accepts_turns();
    let copy_key = format!("copy-{}", message.id);
    let mut bar = row()
        .role("toolbar")
        .label("Message actions")
        .items_center()
        .gap(2.0)
        .min_h(28.0);
    let confirming = room(s).confirm_regen.as_deref() == Some(message.id.as_str());
    if !message.last_reply && !confirming {
        bar = bar.group_opacity(0.0, 1.0);
    }
    bar = bar.child(if md::is_copied(s, &copy_key) {
        done(k, "Copied")
    } else {
        let (text, flag) = (message.content.clone(), copy_key.clone());
        action(k, &icons::COPY, "Copy message", move |s, tx| {
            tx.copy(text.clone());
            md::mark_copied(s, &flag);
        })
        .key(copy_key)
    });
    if message.regenerate.is_some() {
        bar = bar.child(regenerate(k, message, confirming));
    }
    if message.can_continue {
        bar = bar.child(
            Button::new("Continue")
                .variant(ButtonVariant::Ghost)
                .help("Asks the bot to carry on from its tool limit")
                .on_press(|s: &mut App| s.session.continue_from_limit())
                .build(k)
                .key(format!("continue-{}", message.id)),
        );
    }
    if message.can_edit {
        let text = message.content.clone();
        bar = bar.child(
            action(k, &icons::EDIT, "Edit and send again", move |s, tx| {
                room_mut(s).confirm_regen = None;
                s.session.edit_text(text.clone());
                composer::focus(tx);
            })
            .key(format!("edit-{}", message.id)),
        );
    }
    if accepts {
        let text = message.content.clone();
        bar = bar.child(
            action(k, &icons::CHAT, "Quote in the message box", move |s, tx| {
                room_mut(s).confirm_regen = None;
                let next = chat_compose::quote_reply_text(&s.session.composer, &text);
                s.session.replace_composer(next);
                composer::focus(tx);
            })
            .key(format!("quote-{}", message.id)),
        );
    }
    let id = message.id.clone();
    bar = bar.child(
        if message.pinned {
            action(k, &icons::PIN, "Unpin from this chat", move |s, _| {
                s.session.unpin_message(&id);
            })
        } else {
            action(k, &icons::PIN, "Pin in this chat", move |s, _| {
                s.session.pin_message(&id);
            })
        }
        .key(format!("pin-{}", message.id)),
    );
    let id = message.id.clone();
    bar = bar.child(
        action(
            k,
            &icons::BRANCH,
            "Start a new chat from here",
            move |s, _| {
                s.session.branch_from_message(&id);
            },
        )
        .key(format!("branch-{}", message.id)),
    );
    bar = bar.child(if room(s).added_tasks.contains(&message.id) {
        done(k, "Task added")
    } else {
        let (id, text) = (message.id.clone(), message.content.clone());
        action(
            k,
            &icons::PLUS,
            "Create a task from this message",
            move |s, _| {
                s.session
                    .add_task(chat_compose::task_title_from_message(&text), None);
                room_mut(s).added_tasks.insert(id.clone());
            },
        )
        .key(format!("task-{}", message.id))
    });
    if !message.user {
        bar = bar.child(if room(s).pinned_memory.contains(&message.id) {
            done(k, "Saved to memory")
        } else {
            let (id, text) = (message.id.clone(), message.content.clone());
            action(
                k,
                &icons::MEMORY,
                "Save this reply to memory",
                move |s, _| {
                    if let Some(content) = helpers::pin_memory_content(&text)
                        && s.session.pin_memory(content)
                    {
                        room_mut(s).pinned_memory.insert(id.clone());
                    }
                },
            )
            .key(format!("remember-{}", message.id))
        });
    }
    let line = row().w_full();
    if message.user {
        line.justify_end()
    } else {
        line
    }
    .child(bar)
}

/// Sends the last question again. A draft in the box would be replaced, so that takes a
/// second press.
fn regenerate(k: &Kit, message: &MsgRow, confirming: bool) -> El {
    let id = message.id.clone();
    let question = message.regenerate.clone().unwrap_or_default();
    let press = move |s: &mut App, tx: &mut Tx| {
        if s.session.composer.trim().is_empty() || confirming {
            room_mut(s).confirm_regen = None;
            s.session.regenerate(question.clone());
            tx.scroll_to_bottom(rows::feed_key(&s.session.conversation));
        } else {
            room_mut(s).confirm_regen = Some(id.clone());
        }
    };
    if confirming {
        Button::new("Replace draft?")
            .variant(ButtonVariant::Warning)
            .help("Replaces your unsent draft and asks again")
            .on_press(press)
            .build(k)
    } else {
        action(k, &icons::REFRESH, "Regenerate reply", press)
    }
    .key(format!("regenerate-{}", message.id))
}

/// A short event between messages: a route change or a shortened context.
pub fn event_line(k: &Kit, icon: &'static Icon, words: &str) -> El {
    row()
        .w_full()
        .justify_center()
        .items_center()
        .gap(6.0)
        .py(4.0)
        .child(rune::icon(icon, 12.0).color(k.c.text_faint))
        .child(para(helpers::plain(words), k.ty.small, k.c.text_muted))
}
