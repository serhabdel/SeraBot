//! Question and secret cards a bot puts in the chat, and the quiet line they leave.
//!
//! A secret lives only in a secure text edit of this view. Saving moves it into a
//! zeroizing buffer and drops the edit before the request starts.

use rune::{El, TextEdit, Tx, col, row};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Kit, TextInput};
use serabot_desktop::chat_cards::{self, CardBody, CardView, MAX_ANSWER, QuestionCard, SecretCard};
use serabot_desktop::session::Section;
use zeroize::Zeroizing;

use super::approvals::is_busy;
use super::helpers::{self, line, para};
use super::{room, room_mut};
use crate::app::{App, avatars, icons, widgets};

pub fn pending(s: &App, k: &Kit, card: &CardView) -> El {
    match &card.body {
        CardBody::Question(question) => question_card(s, k, card, question),
        CardBody::Secret(secret) => secret_card(s, k, card, secret),
    }
}

pub fn resolved(s: &App, k: &Kit, card: &CardView) -> El {
    let mut copy = col().gap(2.0).grow(1.0).min_w(0.0);
    if let Some(prompt) = chat_cards::resolved_prompt(card) {
        copy = copy.child(para(prompt, k.ty.small, k.c.text_faint));
    }
    row()
        .w_full()
        .gap(10.0)
        .items_center()
        .py(6.0)
        .child(avatars::bot(
            s,
            k,
            &card.bot,
            &s.session.bot_avatar(&card.bot),
            24.0,
        ))
        .child(copy.child(para(
            helpers::plain(&chat_cards::resolved_line(card)),
            k.ty.ui,
            k.c.text_muted,
        )))
}

fn mark_busy(s: &mut App, id: &str) {
    let until = helpers::now_ms() + helpers::BUSY_MS;
    room_mut(s).busy.insert(id.to_owned(), until);
}

fn shell(k: &Kit, card: &CardView, label: String) -> El {
    col()
        .key(format!("card-body-{}", card.id))
        .role("group")
        .label(label)
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
}

fn answer(s: &mut App, id: &str, option: &str) {
    if is_busy(s, id) {
        return;
    }
    mark_busy(s, id);
    s.session.answer_card(id.to_owned(), option.to_owned());
}

fn answer_typed(s: &mut App, id: &str) {
    let typed = room(s).answers.get(id).map(|edit| edit.text.clone());
    if let Some(typed) = typed.as_deref().and_then(chat_cards::clean_answer)
        && !is_busy(s, id)
    {
        room_mut(s).answers.remove(id);
        answer(s, id, &typed);
    }
}

fn question_card(s: &App, k: &Kit, card: &CardView, question: &QuestionCard) -> El {
    let name = s.session.bot_display_name(&card.bot);
    let busy = is_busy(s, &card.id);
    let mut body = shell(k, card, format!("Question from {name}"))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(avatars::bot(
                    s,
                    k,
                    &card.bot,
                    &s.session.bot_avatar(&card.bot),
                    24.0,
                ))
                .child(line(
                    format!("{name} asks"),
                    k.ty.small_medium,
                    k.c.text_muted,
                )),
        )
        .child(para(question.question.clone(), k.ty.body_medium, k.c.text_base).selectable(true));
    if let Some(context) = &question.context {
        body = body.child(para(context.clone(), k.ty.ui, k.c.text_muted).selectable(true));
    }
    if !question.options.is_empty() {
        let mut options = row()
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .role("group")
            .label("Answers");
        for (index, option) in question.options.iter().enumerate() {
            let (id, value) = (card.id.clone(), option.clone());
            options = options.child(
                Button::new(option.clone())
                    .variant(ButtonVariant::Neutral)
                    .control_size(rune_kit::ControlSize::Large)
                    .disabled(busy)
                    .on_press(move |s: &mut App| answer(s, &id, &value))
                    .build(k)
                    .key(format!("answer-{}-{index}", card.id))
                    .max_w_full(),
            );
        }
        body = body.child(options);
    }
    let skip = {
        let id = card.id.clone();
        Button::new("Skip")
            .variant(ButtonVariant::Ghost)
            .disabled(busy)
            .on_press(move |s: &mut App| {
                mark_busy(s, &id);
                s.session.decline_card(id.clone());
            })
            .build(k)
            .key(format!("skip-{}", card.id))
    };
    if !question.allow_free_text {
        return body.child(skip);
    }
    let blank = TextEdit::new("");
    let edit = room(s).answers.get(&card.id).unwrap_or(&blank);
    let chars = edit.text.chars().count();
    let over = chars > MAX_ANSWER;
    let sendable = !busy && chat_cards::clean_answer(&edit.text).is_some();
    let (edit_id, submit_id, send_id) = (card.id.clone(), card.id.clone(), card.id.clone());
    body = body.child(
        TextInput::new(edit)
            .label("Your answer")
            .placeholder("Type another answer")
            .disabled(busy)
            .width(None)
            .on_edit(move |s: &mut App| room_mut(s).answers.entry(edit_id.clone()).or_default())
            .on_submit(move |s: &mut App, _: &mut Tx| answer_typed(s, &submit_id))
            .build(k)
            .key(format!("answer-text-{}", card.id))
            .w_full(),
    );
    if chars >= MAX_ANSWER * 4 / 5 {
        body = body.child(if over {
            para(
                format!(
                    "This answer is {} characters over the {MAX_ANSWER} limit.",
                    chars - MAX_ANSWER
                ),
                k.ty.small,
                k.c.danger.fg,
            )
        } else {
            para(
                format!("{chars} of {MAX_ANSWER} characters"),
                k.ty.small,
                k.c.text_muted,
            )
        });
    }
    body.child(
        row()
            .gap(8.0)
            .child(
                Button::new(if busy { "Sending…" } else { "Send answer" })
                    .variant(ButtonVariant::Submit)
                    .disabled(!sendable)
                    .on_press(move |s: &mut App| answer_typed(s, &send_id))
                    .build(k)
                    .key(format!("send-answer-{}", card.id)),
            )
            .child(skip),
    )
}

fn save_secret(s: &mut App, id: &str) {
    if is_busy(s, id) {
        return;
    }
    // Dropping the secure edit wipes its text; only the zeroizing copy travels.
    let Some(field) = room_mut(s).secrets.remove(id) else {
        return;
    };
    let value = Zeroizing::new(field.edit.text.clone());
    drop(field);
    if value.is_empty() {
        return;
    }
    mark_busy(s, id);
    s.session.submit_secret_card(id.to_owned(), value);
}

fn secret_card(s: &App, k: &Kit, card: &CardView, secret: &SecretCard) -> El {
    let name = s.session.bot_display_name(&card.bot);
    let busy = is_busy(s, &card.id);
    let blank = super::SecretField::default();
    let field = room(s).secrets.get(&card.id).unwrap_or(&blank);
    let mut facts = col()
        .w_full()
        .gap(4.0)
        .child(fact(k, "Name", &secret.name))
        .child(fact(k, "Kind", chat_cards::secret_kind_label(secret.kind)));
    if let Some(username) = &secret.username {
        facts = facts.child(fact(k, "Account", username));
    }
    if !secret.domains.is_empty() {
        facts = facts.child(fact(k, "Sites", &secret.domains.join(", ")));
    }
    if !secret.reason.is_empty() {
        facts = facts.child(fact(k, "Reason", &secret.reason));
    }
    let mut body = shell(k, card, format!("Secret request from {name}"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(widgets::icon(k, &icons::LOCK, 16.0))
                .child(line(
                    chat_cards::secret_title(secret.purpose),
                    k.ty.body_medium,
                    k.c.text_base,
                )),
        )
        .child(facts);
    if secret.replaces {
        body = body.child(para(
            format!(
                "This replaces the entry named “{}” in your vault.",
                secret.name
            ),
            k.ty.ui,
            k.c.warning.fg,
        ));
    }
    let (edit_id, submit_id, show_id) = (card.id.clone(), card.id.clone(), card.id.clone());
    let (save_id, decline_id) = (card.id.clone(), card.id.clone());
    let input = TextInput::new(&field.edit)
        .label("Secret value")
        .placeholder("Paste or type the value")
        .secure()
        .revealed(field.shown)
        .disabled(busy)
        .width(None)
        .on_edit(move |s: &mut App| {
            &mut room_mut(s).secrets.entry(edit_id.clone()).or_default().edit
        })
        .on_submit(move |s: &mut App, _: &mut Tx| save_secret(s, &submit_id))
        .build(k)
        .key(format!("secret-{}", card.id))
        .grow(1.0)
        .min_w(0.0);
    let eye = IconButton::new(if field.shown {
        &icons::EYE_OFF
    } else {
        &icons::EYE
    })
    .label(if field.shown {
        "Hide what I typed"
    } else {
        "Show what I typed"
    })
    .variant(IconButtonVariant::Ghost)
    .side(32.0)
    .disabled(busy)
    .on_press(move |s: &mut App| {
        let field = room_mut(s).secrets.entry(show_id.clone()).or_default();
        field.shown = !field.shown;
    })
    .build(k);
    body.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(input)
            .child(eye),
    )
    .child(para(
        format!(
            "Stored encrypted in your vault. Neither {name} nor any AI model can read the value."
        ),
        k.ty.small,
        k.c.text_muted,
    ))
    .child(
        row()
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .child(
                Button::new(if busy { "Saving…" } else { "Save to vault" })
                    .variant(ButtonVariant::Submit)
                    .disabled(busy || field.edit.text.is_empty())
                    .on_press(move |s: &mut App| save_secret(s, &save_id))
                    .build(k)
                    .key(format!("save-secret-{}", card.id)),
            )
            .child(
                Button::new("Decline")
                    .variant(ButtonVariant::Neutral)
                    .disabled(busy)
                    .on_press(move |s: &mut App| {
                        room_mut(s).secrets.remove(&decline_id);
                        mark_busy(s, &decline_id);
                        s.session.decline_card(decline_id.clone());
                    })
                    .build(k)
                    .key(format!("decline-card-{}", card.id)),
            )
            .child(
                Button::new("Open vault")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.session.open_page(Section::Vault))
                    .build(k),
            ),
    )
}

fn fact(k: &Kit, name: &str, value: &str) -> El {
    row()
        .w_full()
        .gap(12.0)
        .child(line(name.to_owned(), k.ty.ui, k.c.text_faint).w(64.0))
        .child(
            para(value.to_owned(), k.ty.ui, k.c.text_base)
                .grow(1.0)
                .selectable(true),
        )
}
