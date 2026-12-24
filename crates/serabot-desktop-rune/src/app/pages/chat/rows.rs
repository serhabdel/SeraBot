//! The transcript as a flat list of rows, rebuilt only when it changed.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use serabot_desktop::chat_cards::{self, CardState, CardView};
use serabot_desktop::media_view::offers_continue;
use serabot_desktop::route_chip::{self, SwitchRow};
use serabot_desktop::runs::CompactionRow;
use serabot_desktop::{AttachmentInfo, LibraryEntry, Role, TaskStatus, chat_feed, turn_trace};

use super::helpers;
use crate::app::App;

/// One message as the transcript draws it.
#[derive(Clone)]
pub struct MsgRow {
    pub id: String,
    pub user: bool,
    pub speaker: String,
    pub avatar: String,
    pub bot: Option<String>,
    pub stamp: String,
    pub content: String,
    pub created_at: String,
    pub haystack: String,
    /// Heading above the first message of a day.
    pub day: Option<String>,
    /// The speaker differs from the message above.
    pub leads: bool,
    pub last_reply: bool,
    pub can_edit: bool,
    /// The question to send again, on the newest reply only.
    pub regenerate: Option<String>,
    pub can_continue: bool,
    /// The turn whose steps and memories belong under this reply.
    pub turn: Option<String>,
    pub pinned: bool,
    pub files: Vec<AttachmentInfo>,
    pub media: Vec<LibraryEntry>,
}

#[derive(Clone)]
pub enum Row {
    /// "Load earlier messages", or why they did not load.
    Older,
    /// Which chat this one carries its memory from.
    MemoryNote(String),
    Message(Rc<MsgRow>),
    Resolved(CardView),
    Switch(SwitchRow),
    Compaction(CompactionRow),
    /// Files that belong to no message on screen.
    Trailing(Vec<LibraryEntry>),
    Card(CardView),
    /// Steps of the turn in progress, before its reply exists.
    Steps,
    Live,
}

impl Row {
    /// Stable across rebuilds, so prepending history keeps the reader's place.
    pub fn key(&self) -> String {
        match self {
            Self::Older => "row-older".into(),
            Self::MemoryNote(_) => "row-memory-note".into(),
            Self::Message(row) => message_key(&row.id),
            Self::Resolved(card) | Self::Card(card) => format!("card-{}", card.id),
            Self::Switch(row) => format!("switch-{}", row.id),
            Self::Compaction(row) => format!("compaction-{}-{}", row.task_id, row.at),
            Self::Trailing(_) => "row-trailing".into(),
            Self::Steps => "row-steps".into(),
            Self::Live => "row-live".into(),
        }
    }
}

pub fn message_key(id: &str) -> String {
    format!("msg-{id}")
}

/// The feed viewport of a conversation. Its scroll position is its own.
pub fn feed_key(conversation: &str) -> String {
    format!("chat-feed-{conversation}")
}

thread_local! {
    static MESSAGES: RefCell<(u64, Rc<Vec<Rc<MsgRow>>>)> = RefCell::default();
}

fn fingerprint(s: &App, idle: bool, today: &str) -> u64 {
    let state = &s.session.state;
    let mut context = DefaultHasher::new();
    s.session.conversation.hash(&mut context);
    s.session.conversation_kind().hash(&mut context);
    (idle, today, state.bot_chat_binding).hash(&mut context);
    for bot in &state.listed_bots {
        (
            &bot.id,
            &bot.display_name,
            &bot.title,
            &bot.role,
            &bot.avatar,
        )
            .hash(&mut context);
    }
    for pin in &state.pins {
        (&pin.id, &pin.content).hash(&mut context);
    }
    for entry in &state.library {
        (&entry.hash, &entry.created_at).hash(&mut context);
    }
    chat_feed::transcript_fingerprint(
        &state.messages,
        context.finish(),
        state.turns.revision(),
        &state.activity,
    )
}

/// The messages worth drawing: retries of the same question appear once.
pub fn messages(s: &App) -> Rc<Vec<Rc<MsgRow>>> {
    let state = &s.session.state;
    let idle = state.task.as_ref().is_none_or(|t| t.status.terminal());
    let today = helpers::today();
    let print = fingerprint(s, idle, &today);
    if let Some(rows) = MESSAGES.with(|cache| {
        let cache = cache.borrow();
        (cache.0 == print).then(|| Rc::clone(&cache.1))
    }) {
        return rows;
    }
    let all = &state.messages;
    let last_user = all.iter().rposition(|m| m.role == Role::User);
    let last_bot = all.iter().rposition(|m| m.role != Role::User);
    let question = last_user.map(|index| all[index].content.clone());
    let turns = turn_trace::anchors(
        all.iter()
            .map(|m| (m.role == Role::User, m.turn_id.as_deref())),
    );
    let repeats = chat_feed::retry_duplicates(
        &all.iter()
            .map(|m| {
                (
                    m.role == Role::User,
                    m.content.as_str(),
                    m.attachments.len(),
                )
            })
            .collect::<Vec<_>>(),
    );
    let mut library = chat_feed::assign_library_to_messages(all, &state.library);
    let mut rows = Vec::with_capacity(all.len());
    let mut previous_speaker: Option<String> = None;
    let mut previous_day: Option<String> = None;
    for (index, message) in all.iter().enumerate() {
        if repeats[index] {
            continue;
        }
        let user = message.role == Role::User;
        let (speaker, avatar, bot) = s.session.message_speaker(message);
        let day_now = chat_feed::day_key(&message.created_at, &today);
        let day = day_now
            .as_ref()
            .filter(|now| previous_day.as_ref() != Some(now))
            .map(|now| chat_feed::day_heading(now, &today));
        if day_now.is_some() {
            previous_day = day_now;
        }
        let leads = day.is_some() || previous_speaker.as_ref() != Some(&speaker);
        previous_speaker = Some(speaker.clone());
        rows.push(Rc::new(MsgRow {
            haystack: chat_feed::cached_search_haystack(&message.id, &message.content, &speaker),
            id: message.id.clone(),
            user,
            speaker,
            avatar,
            bot,
            stamp: helpers::msg_stamp(&message.created_at, &today),
            content: message.content.clone(),
            created_at: message.created_at.clone(),
            day,
            leads,
            last_reply: Some(index) == last_bot,
            can_edit: idle && Some(index) == last_user,
            regenerate: (idle && Some(index) == last_bot)
                .then(|| question.clone())
                .flatten(),
            can_continue: idle && offers_continue(all, index),
            turn: turns.get(index).cloned().flatten(),
            pinned: state.pins.iter().any(|pin| pin.id == message.id),
            files: message.attachments.clone(),
            media: if user {
                Vec::new()
            } else {
                library.by_message.remove(&message.id).unwrap_or_default()
            },
        }));
    }
    let rows = Rc::new(rows);
    MESSAGES.with(|cache| *cache.borrow_mut() = (print, Rc::clone(&rows)));
    rows
}

/// Whether the steps of the running turn already hang under one of its replies.
pub fn steps_attached(s: &App) -> bool {
    let state = &s.session.state;
    let task = state.activity.task_id.as_str();
    !task.is_empty()
        && state.messages.iter().rev().any(|message| {
            message.role != Role::User
                && message
                    .turn_id
                    .as_deref()
                    .and_then(|turn| state.turns.get(turn))
                    .is_some_and(|trace| trace.activity.task_id == task)
        })
}

/// A message sent but not yet confirmed by the server.
pub fn sending(s: &App) -> bool {
    s.session
        .state
        .messages
        .last()
        .is_some_and(|m| m.role == Role::User && m.id.starts_with("opt-"))
}

/// Everything in the transcript, top to bottom.
pub fn build(s: &App) -> Vec<Row> {
    let state = &s.session.state;
    let messages = messages(s);
    let times: Vec<String> = messages.iter().map(|m| m.created_at.clone()).collect();
    let mut resolved: Vec<Vec<CardView>> = vec![Vec::new(); times.len() + 1];
    let mut pending = Vec::new();
    for card in state.cards.iter().filter_map(CardView::from_card) {
        if card.state == CardState::Pending {
            pending.push(card);
        } else {
            resolved[chat_cards::insert_index(&times, &card.created_at)].push(card);
        }
    }
    let mut switches = route_chip::place_rows(
        &times,
        route_chip::switch_rows(&s.session.route_options(), &state.route_events),
    );
    let mut compactions = chat_cards::place_compactions(&times, &state.runs.compactions);
    let mut rows = Vec::with_capacity(times.len() + 6);
    if state.has_more_history && state.history_loaded {
        rows.push(Row::Older);
    }
    if let Some(note) = memory_note(s) {
        rows.push(Row::MemoryNote(note));
    }
    for (index, slot) in resolved.iter_mut().enumerate() {
        rows.extend(slot.drain(..).map(Row::Resolved));
        if let Some(placed) = switches.get_mut(index) {
            rows.extend(placed.drain(..).map(Row::Switch));
        }
        if let Some(placed) = compactions.get_mut(index) {
            rows.extend(placed.drain(..).map(Row::Compaction));
        }
        if let Some(message) = messages.get(index) {
            rows.push(Row::Message(Rc::clone(message)));
        }
    }
    let trailing = chat_feed::assign_library_to_messages(&state.messages, &state.library).trailing;
    if !trailing.is_empty() {
        rows.push(Row::Trailing(trailing));
    }
    let running = state.task.as_ref().is_some_and(|t| !t.status.terminal());
    if !state.activity.steps.is_empty() && !steps_attached(s) {
        rows.push(Row::Steps);
    }
    rows.extend(pending.into_iter().map(Row::Card));
    let waiting = state
        .task
        .as_ref()
        .is_some_and(|t| t.status == TaskStatus::WaitingModel);
    if running || waiting || sending(s) || s.session.needs_review_active() {
        rows.push(Row::Live);
    }
    rows
}

fn memory_note(s: &App) -> Option<String> {
    let session = &s.session;
    let chat = session.bot_chat(&session.conversation)?;
    let bot = session.conversation_bot(&chat.id)?;
    let previous = chat
        .carried_from
        .as_deref()
        .and_then(|id| session.bot_chat(id))
        .map(|before| match before.title.as_deref().map(str::trim) {
            Some(title) if !title.is_empty() => title.to_owned(),
            _ => "the main chat".to_owned(),
        });
    serabot_desktop::bot_chats::memory_divider(
        chat,
        previous.as_deref(),
        &session.bot_display_name(&bot),
    )
}
