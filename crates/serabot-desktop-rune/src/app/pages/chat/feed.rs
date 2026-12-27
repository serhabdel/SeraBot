//! The transcript: a virtual list that stays at the newest message until the reader
//! scrolls away, and says how many arrived meanwhile.

use std::rc::Rc;

use rune::{El, GrowthSpec, ScrollSpec, Tx, col, row};
use rune_kit::{Button, ButtonVariant, Kit, ScrollBar as _, Skeleton, Spinner};
use serabot_desktop::chat_feed;
use serabot_desktop::session::Section;

use super::helpers::{self, COLUMN, button, line, para};
use super::rows::{self, Row};
use super::{Popup, cards, composer, files, live, message, room, room_mut};
use crate::app::{App, avatars, icons, widgets};

pub fn jump_to_latest(s: &mut App, tx: &mut Tx) {
    room_mut(s).away_from = None;
    tx.scroll_to_bottom(rows::feed_key(&s.session.conversation));
}

/// Shows message `id` in the middle of the feed.
pub fn jump_to(s: &mut App, tx: &mut Tx, id: &str) {
    if let Some(last) = s.session.state.messages.last() {
        let last = last.id.clone();
        room_mut(s).away_from.get_or_insert(last);
    }
    tx.scroll_center(rows::message_key(id));
}

pub fn view(s: &App, k: &Kit) -> El {
    let state = &s.session.state;
    let area = col().w_full().grow(1.0).min_h(0.0);
    if state.history_failed && state.messages.is_empty() {
        return area.justify_center().items_center().px(24.0).child(
            widgets::failed(
                k,
                "This conversation did not load. Nothing is lost: your messages are still on the server.",
                |s| s.session.retry_history(),
            )
            .max_w(480.0),
        );
    }
    if !state.history_loaded && state.messages.is_empty() {
        return area.child(loading(k));
    }
    let list = rows::build(s);
    if list.is_empty() {
        return area.child(empty(s, k));
    }
    let count = list.len();
    let list = Rc::new(list);
    let (keys, built, kit) = (Rc::clone(&list), Rc::clone(&list), k.clone());
    let feed = col()
        .key(rows::feed_key(&s.session.conversation))
        .role("log")
        .label("Messages")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .on_at_bottom_if(|s: &mut App, at| {
            let newest = s.session.state.messages.last().map(|m| m.id.clone());
            let away = &mut room_mut(s).away_from;
            let was = away.is_some();
            if at {
                *away = None;
            } else if away.is_none() {
                *away = newest;
            }
            was != away.is_some()
        })
        .child(
            col()
                .key("rows")
                .w_full()
                .py(12.0)
                .growth(GrowthSpec::default())
                .selection_group(true)
                .virtual_rows(
                    count,
                    96.0,
                    move |_: &App, i| keys.get(i).map(Row::key).unwrap_or_default().into(),
                    move |s: &App, i| match built.get(i) {
                        Some(entry) => centered(draw(s, &kit, entry)),
                        None => col(),
                    },
                )
                .on_visible_rows(|s: &mut App, range| {
                    let room = room_mut(s);
                    let moved = room.top_row != Some(range.start);
                    room.top_row = Some(range.start);
                    // Only the open index marks where the reader is.
                    moved && room.popup == Some(Popup::Index)
                }),
        )
        // Wrap last: ScrollBar::scroll_bar returns an outer wrapper, so any
        // .child() after it would land outside the scroll viewport.
        .scroll_bar(k);
    let mut area = area.child(feed);
    if let Some(pill) = latest_pill(s, k) {
        area = area.child(pill);
    }
    area
}

/// The reading column, centred in whatever width the window has.
fn centered(content: El) -> El {
    row()
        .w_full()
        .justify_center()
        .px(20.0)
        .py(4.0)
        .child(content.w_full().max_w(COLUMN))
}

fn draw(s: &App, k: &Kit, entry: &Row) -> El {
    match entry {
        Row::Older => older(s, k),
        Row::MemoryNote(words) => memory_note(k, words),
        Row::Message(row) => message::view(s, k, row),
        Row::Resolved(card) => cards::resolved(s, k, card),
        Row::Card(card) => cards::pending(s, k, card),
        Row::Switch(row) => message::event_line(k, &icons::REFRESH, &row.text),
        Row::Compaction(row) => message::event_line(k, &icons::HISTORY, &row.text),
        Row::Trailing(entries) => files::trailing(s, k, entries),
        Row::Steps => live::steps(s, k),
        Row::Live => live::card(s, k),
    }
}

fn older(s: &App, k: &Kit) -> El {
    let state = &s.session.state;
    let body = row()
        .w_full()
        .justify_center()
        .items_center()
        .gap(8.0)
        .min_h(36.0);
    if state.older_loading {
        return body
            .role("status")
            .child(Spinner::new().size(14.0).build(k))
            .child(line(
                "Loading earlier messages…",
                k.ty.small,
                k.c.text_muted,
            ));
    }
    let failed = state.older_error.is_some();
    let mut body = body.flex_wrap();
    if let Some(error) = &state.older_error {
        body = body.child(para(helpers::plain(error), k.ty.small, k.c.danger.fg));
    }
    body.child(button(
        k,
        if failed {
            "Try again"
        } else {
            "Load earlier messages"
        },
        ButtonVariant::Ghost,
        |s| s.session.load_older_messages(),
    ))
}

fn memory_note(k: &Kit, words: &str) -> El {
    row()
        .w_full()
        .flex_wrap()
        .justify_center()
        .items_center()
        .gap(6.0)
        .child(rune::icon(&icons::MEMORY, 14.0).color(k.c.text_faint))
        .child(para(helpers::plain(words), k.ty.small, k.c.text_muted))
        .child(button(k, "Open memory", ButtonVariant::Ghost, |s| {
            s.session.open_page(Section::Memory);
        }))
}

fn loading(k: &Kit) -> El {
    let mut lines = col().w_full().gap(28.0).py(28.0).label("Loading messages");
    for count in [2, 4, 3] {
        lines = lines.child(
            col()
                .w_full()
                .gap(10.0)
                .child(Skeleton::new().width(140.0).height(14.0).build(k))
                .child(Skeleton::new().lines(count).build(k)),
        );
    }
    centered(lines)
}

/// Replies that arrived since the reader scrolled up.
fn unseen(s: &App) -> usize {
    let Some(from) = &room(s).away_from else {
        return 0;
    };
    s.session
        .state
        .messages
        .iter()
        .rev()
        .take_while(|m| m.id != *from)
        .filter(|m| m.role != serabot_desktop::Role::User)
        .count()
}

fn latest_pill(s: &App, k: &Kit) -> Option<El> {
    room(s).away_from.as_ref()?;
    let words = match chat_feed::unseen_badge(unseen(s)) {
        Some(count) => format!("{count} new"),
        None => "Latest".to_owned(),
    };
    Some(
        row()
            .pin(Some(0.0), None, Some(0.0), Some(12.0))
            .justify_center()
            .child(
                Button::new(words)
                    .help("Jump to latest")
                    .icon(&icons::ARROW_DOWN)
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut App, tx: &mut Tx| jump_to_latest(s, tx))
                    .build(k)
                    .key("jump-latest"),
            ),
    )
}

/// A chat nobody has written in yet.
fn empty(s: &App, k: &Kit) -> El {
    let session = &s.session;
    let accepts = session.conversation_accepts_turns();
    let bot = session.conversation_bot(&session.conversation);
    let name = live::active_name(s);
    let mut body = col()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(avatars::conversation(
            s,
            k,
            &session.conversation,
            &bot.as_deref()
                .map_or_else(|| "S".to_owned(), |id| session.bot_avatar(id)),
            44.0,
        ))
        .child(para(
            format!("Chat with {name}"),
            crate::app::theme::SECTION_TITLE,
            k.c.text_base,
        ));
    if !accepts {
        return centred_page(body.child(para(
            "This conversation is read-only. Open a bot's chat to send a message.",
            k.ty.ui,
            k.c.text_muted,
        )));
    }
    body = body.child(para(
        "Write below, or start from one of these.",
        k.ty.ui,
        k.c.text_muted,
    ));
    let mut ideas = col().w_full().max_w(480.0).gap(2.0).pt(12.0);
    let offers = chat_feed::quick_chips(bot.as_deref())
        .iter()
        .chain(chat_feed::suggestions(bot.as_deref()));
    for (index, idea) in offers.take(5).enumerate() {
        let words = helpers::plain(idea);
        let fill = (*idea).to_owned();
        ideas = ideas.child(
            helpers::press_row(
                k,
                format!("idea-{index}"),
                false,
                para(words, k.ty.ui, k.c.text_base),
            )
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.session.replace_composer(fill.clone());
                composer::focus(tx);
            }),
        );
    }
    centred_page(body.child(ideas))
}

fn centred_page(content: El) -> El {
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .justify_center()
        .py(16.0)
        .child(centered(content))
}
