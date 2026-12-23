//! The right column: the open message, or the scheduled or snoozed item.
//! Every field of a message is untrusted and drawn as text only.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Skeleton, TextInput};
use serabot_desktop::mail_view::{
    full_date_label, initials, parse_mail_date, sender_email, sender_name,
};
use serabot_desktop::{MailMessageInfo, ScheduledMailItem};

use super::logic::{
    self, Seed, folder_icon_and_label, format_bytes, is_starred, is_unread, own_address_of,
    readable_body,
};
use super::{SCHEDULED, SNOOZED, State, actions, compose, offset_min};
use crate::app::{App, icons, theme, widgets};

const ASK_TASKS: [(&str, &str); 5] = [
    (
        "Summarize",
        "Summarize this email in a few bullet points and tell me whether I need to act.",
    ),
    (
        "Draft a reply",
        "Read this email and draft a short, polite reply for me to review. Do not send it.",
    ),
    (
        "Draft HTML reply",
        "Read this email and draft a polished HTML reply with my signature using mail_draft for me to review.",
    ),
    (
        "Extract tasks",
        "Read this email and list any tasks or deadlines in it. Offer to add them to my tasks and wait for my answer.",
    ),
    (
        "Suggest replies",
        "Read this email and give me three short reply options I can pick from: agree, decline, and ask for more time.",
    ),
];

pub fn pane(s: &App, k: &Kit) -> El {
    let m = &s.ui.mail;
    let body = if m.folder == SCHEDULED {
        scheduled(k, m)
    } else if m.folder == SNOOZED {
        hint(
            k,
            "Snoozed messages leave your list and come back, unread, at the time you chose.",
        )
    } else if m.loading_reader {
        col()
            .w_full()
            .gap(10.0)
            .child(Skeleton::new().size(320.0, 18.0).build(k))
            .child(Skeleton::new().size(200.0, 14.0).build(k))
            .child(Skeleton::new().size(360.0, 14.0).build(k))
    } else {
        match &m.selected {
            Some(msg) => message(k, m, msg),
            None => col()
                .w_full()
                .child(widgets::empty(
                    k,
                    &icons::CHAT,
                    "Select a message to read it.",
                    "Press ? for keyboard shortcuts.",
                    None,
                )),
        }
    };
    let key = match &m.selected {
        Some(msg) => format!("mail-reader-{}", msg.uid),
        None => "mail-reader".to_owned(),
    };
    col().min_h(0.0).child(widgets::scroll(
        k,
        &key,
        col().w_full().padding(20.0).gap(14.0).child(body),
    ))
}

fn hint(k: &Kit, value: &str) -> El {
    col().w_full().child(widgets::muted(k, value))
}

fn title(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(theme::SECTION_TITLE)
        .color(k.c.text_base)
        .role("heading")
        .wrap()
        .w_full()
}

fn small(k: &Kit, value: String) -> El {
    text(value)
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap()
        .w_full()
}

fn message(k: &Kit, m: &State, msg: &MailMessageInfo) -> El {
    let offset = offset_min();
    let date = parse_mail_date(&msg.date)
        .map_or_else(|| msg.date.clone(), |ts| full_date_label(ts, offset));
    let subject = if msg.subject.is_empty() {
        "(No subject)"
    } else {
        msg.subject.as_str()
    };
    let name = match sender_name(&msg.from) {
        n if n.trim().is_empty() => "(Unknown sender)".to_owned(),
        n => n,
    };
    let mut who = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(name)
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(small(
            k,
            format!("{} \u{b7} {date}", sender_email(&msg.from)),
        ));
    if !msg.to.is_empty() {
        who = who.child(small(k, format!("To: {}", msg.to)));
    }
    if !msg.cc.is_empty() {
        who = who.child(small(k, format!("Cc: {}", msg.cc)));
    }
    let avatar = col()
        .w(36.0)
        .h(36.0)
        .shrink(0.0)
        .items_center()
        .justify_center()
        .radius(18.0)
        .fill(k.c.layer_02)
        .child(
            text(initials(&msg.from))
                .font(k.ty.ui_medium)
                .color(k.c.text_muted),
        );

    let mut body = col()
        .w_full()
        .gap(14.0)
        .child(title(k, subject))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(avatar)
                .child(who),
        )
        .child(toolbar(k, m, msg));

    if m.ask_open {
        body = body.child(ask_strip(k));
    }
    if let Some(banner) = unsubscribe(k, m, msg) {
        body = body.child(banner);
    }
    if msg.has_remote_images {
        body = body.child(note(
            k,
            "Remote images are not loaded. This reader shows the text of the message only.",
        ));
    }
    let shown = readable_body(msg);
    body = body
        .child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(if shown.trim().is_empty() {
            widgets::muted(k, "This message has no text.")
        } else {
            text(shown)
                .font(k.ty.body)
                .color(k.c.text_base)
                .wrap()
                .w_full()
                .selectable(true)
        });
    if !msg.attachments.is_empty() {
        body = body.child(attachments(k, msg));
    }
    body
}

fn note(k: &Kit, value: &str) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .child(widgets::icon(k, &icons::SHIELD, 16.0))
        .child(widgets::muted(k, value).grow(1.0).min_w(0.0))
}

fn toolbar(k: &Kit, m: &State, msg: &MailMessageInfo) -> El {
    let uid = msg.uid;
    let unread = is_unread(msg);
    let starred = is_starred(msg);
    let reply = msg.clone();
    let all = msg.clone();
    let forward = msg.clone();
    let own = own_address_of(&m.status, &m.account);
    let ghost = |label: &str, help: &str| {
        Button::new(label.to_owned())
            .variant(ButtonVariant::Ghost)
            .help(help.to_owned())
    };
    let bar = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .child(
            Button::new("Reply")
                .variant(ButtonVariant::Outline)
                .help("Reply (r)")
                .on_press(move |s: &mut App| compose::start(s, Seed::reply_to(&reply)))
                .build(k)
                .key("mail-reply"),
        )
        .child(
            ghost("Reply all", "Reply all (a)")
                .on_press(move |s: &mut App| compose::start(s, Seed::reply_all(&all, &own)))
                .build(k),
        )
        .child(
            ghost("Forward", "Forward (f)")
                .on_press(move |s: &mut App| compose::start(s, Seed::forward_of(&forward)))
                .build(k),
        )
        .child(
            ghost("Archive", "Archive (e)")
                .on_press(move |s: &mut App| actions::archive(s, vec![uid]))
                .build(k),
        )
        .child(
            ghost("Delete", "Delete (#)")
                .on_press(move |s: &mut App| actions::delete(s, vec![uid]))
                .build(k),
        )
        .child(
            ghost("Snooze", "Snooze (z)")
                .on_press(move |s: &mut App| actions::open_snooze(s, vec![uid]))
                .build(k),
        )
        .child(
            ghost(if starred { "Unstar" } else { "Star" }, "Star (s)")
                .on_press(move |s: &mut App| {
                    actions::set_flags(s, vec![uid], None, Some(!starred), None)
                })
                .build(k),
        )
        .child(
            ghost(
                if unread { "Mark read" } else { "Mark unread" },
                "Read or unread (u)",
            )
            .on_press(move |s: &mut App| {
                actions::set_flags(s, vec![uid], Some(unread), None, None)
            })
            .build(k),
        )
        .child(
            ghost("Move", "Move to another folder")
                .expanded(m.move_open)
                .on_press(|s: &mut App| s.ui.mail.move_open = !s.ui.mail.move_open)
                .build(k),
        )
        .child(
            ghost("Ask bot", "Ask a bot about this message")
                .expanded(m.ask_open)
                .on_press(|s: &mut App| s.ui.mail.ask_open = !s.ui.mail.ask_open)
                .build(k),
        );
    let mut out = col().w_full().gap(8.0).child(bar);
    if m.move_open {
        out = out.child(move_row(k, m, uid));
    }
    out
}

fn move_row(k: &Kit, m: &State, uid: u32) -> El {
    let mut line = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .role("group")
        .label("Move to folder")
        .child(widgets::muted(k, "Move to"));
    let mut any = false;
    for folder in m.folders.iter().filter(|f| **f != m.folder) {
        any = true;
        let dest = folder.clone();
        let shown = folder_icon_and_label(folder).1;
        line = line.child(
            Button::new(shown.clone())
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut App| {
                    s.ui.mail.move_open = false;
                    let label = format!("Moved to {shown}");
                    actions::defer_remove(s, vec![uid], Some(dest.clone()), label);
                })
                .build(k)
                .key(format!("mail-move-{folder}")),
        );
    }
    if !any {
        return widgets::muted(k, "This mailbox has no other folder.");
    }
    line
}

fn ask_strip(k: &Kit) -> El {
    let mut buttons = row().w_full().flex_wrap().gap(6.0);
    for (label, instruction) in ASK_TASKS {
        buttons = buttons.child(
            Button::new(label)
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut App| actions::ask_bot(s, instruction))
                .build(k),
        );
    }
    col()
        .w_full()
        .gap(6.0)
        .child(buttons)
        .child(widgets::muted(
            k,
            "Opens a chat with the message filled in. Nothing is sent until you press Send.",
        ))
}

/// The mailing list banner. A link opens only when pressed, and a request is
/// sent only after a second press.
fn unsubscribe(k: &Kit, m: &State, msg: &MailMessageInfo) -> Option<El> {
    let info = msg.unsubscribe.as_ref()?;
    let mailto = info.mailto.clone().filter(|v| !v.trim().is_empty());
    let url = info.url.clone().filter(|v| logic::is_web_link(v));
    if mailto.is_none() && url.is_none() {
        return None;
    }
    let mut line = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01);
    if let Some(mailto) = mailto {
        if m.unsubscribe_confirm {
            line = line
                .child(
                    widgets::muted(k, "Send an unsubscribe request?")
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Send request")
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut App| actions::unsubscribe(s, mailto.clone()))
                        .build(k),
                )
                .child(
                    Button::new("Cancel")
                        .on_press(|s: &mut App| s.ui.mail.unsubscribe_confirm = false)
                        .build(k),
                );
        } else {
            line = line
                .child(
                    widgets::muted(k, "This looks like a mailing list.")
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Unsubscribe")
                        .on_press(|s: &mut App| s.ui.mail.unsubscribe_confirm = true)
                        .build(k),
                );
        }
    } else if let Some(url) = url {
        let shown = url.clone();
        line = line
            .child(
                widgets::muted(k, "This looks like a mailing list.")
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Open unsubscribe page")
                    .icon(&icons::EXTERNAL)
                    .help(shown)
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        if let Err(err) = tx.open_url(&url) {
                            actions::warn(s, format!("Could not open the page: {err}"));
                        }
                    })
                    .build(k),
            );
    }
    Some(line)
}

fn attachments(k: &Kit, msg: &MailMessageInfo) -> El {
    let uid = msg.uid;
    let mut list = col().w_full().gap(4.0).child(widgets::section_title(
        k,
        &format!("Attachments ({})", msg.attachments.len()),
    ));
    for (index, att) in msg.attachments.iter().enumerate() {
        let name = if att.name.is_empty() {
            format!("attachment-{index}")
        } else {
            att.name.clone()
        };
        let (library, disk) = (name.clone(), name.clone());
        list = list.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .py(6.0)
                .child(widgets::icon(k, &icons::PAPERCLIP, 16.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(160.0)
                        .child(
                            text(name)
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .truncate()
                                .w_full(),
                        )
                        .child(small(
                            k,
                            format!("{} \u{b7} {}", att.content_type, format_bytes(att.size)),
                        )),
                )
                .child(
                    Button::new("Save to Library")
                        .on_press(move |s: &mut App| {
                            actions::save_attachment_to_library(s, uid, index, library.clone())
                        })
                        .build(k)
                        .key(format!("mail-att-library-{index}")),
                )
                .child(
                    Button::new("Save to disk")
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            actions::save_attachment_to_disk(s, tx, uid, index, disk.clone())
                        })
                        .build(k)
                        .key(format!("mail-att-disk-{index}")),
                ),
        );
    }
    list
}

fn scheduled(k: &Kit, m: &State) -> El {
    let open: Option<&ScheduledMailItem> = m
        .scheduled_open
        .as_ref()
        .and_then(|id| m.scheduled.iter().find(|x| &x.id == id));
    let Some(item) = open else {
        return hint(k, "Select a scheduled email to inspect or reschedule.");
    };
    let offset = offset_min();
    let subject = if item.subject.is_empty() {
        "(No subject)"
    } else {
        item.subject.as_str()
    };
    let mut body = col().w_full().gap(10.0).child(title(k, subject));
    for (label, list) in [("To", &item.to), ("Cc", &item.cc), ("Bcc", &item.bcc)] {
        if !list.is_empty() {
            body = body.child(small(k, format!("{label}: {}", list.join(", "))));
        }
    }
    body = body.child(small(
        k,
        format!(
            "Send: {} ({})",
            full_date_label(item.send_at, offset),
            item.status
        ),
    ));
    if let Some(err) = &item.last_error {
        body = body.child(
            text(err.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .w_full()
                .role("alert"),
        );
    }
    if item.status == "pending" {
        let id = item.id.clone();
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    Button::new("Reschedule")
                        .variant(ButtonVariant::Outline)
                        .expanded(m.reschedule_open)
                        .on_press(|s: &mut App| {
                            s.ui.mail.reschedule_open = !s.ui.mail.reschedule_open
                        })
                        .build(k),
                )
                .child(
                    Button::new("Cancel scheduled")
                        .on_press(move |s: &mut App| actions::cancel_scheduled(s, id.clone()))
                        .build(k),
                ),
        );
        if m.reschedule_open {
            let at = logic::parse_local_datetime(&m.reschedule.text, offset);
            let id = item.id.clone();
            body = body.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        TextInput::new(&m.reschedule)
                            .on_edit(|s: &mut App| &mut s.ui.mail.reschedule)
                            .label("New send date and time")
                            .placeholder("YYYY-MM-DD HH:MM")
                            .build(k)
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Save")
                            .disabled(at.is_none())
                            .on_press(move |s: &mut App| {
                                if let Some(at) = at {
                                    actions::reschedule(s, id.clone(), at);
                                }
                            })
                            .build(k),
                    ),
            );
        }
    }
    let shown = if item.body.trim().is_empty() {
        item.body_html
            .as_deref()
            .map(logic::strip_html_tags)
            .unwrap_or_default()
    } else {
        item.body.clone()
    };
    body.child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(
            text(shown)
                .font(k.ty.body)
                .color(k.c.text_base)
                .wrap()
                .w_full()
                .selectable(true),
        )
}
