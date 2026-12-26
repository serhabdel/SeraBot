//! Chat page: header, transcript, live cards and composer.
//!
//! Data stays in [`serabot_desktop::session::Session`]. What the reader has open, typed
//! or dismissed in one conversation is a [`Room`]; moving to another conversation starts
//! a fresh one, so no handler has to reset fields by hand.

mod approvals;
mod cards;
mod composer;
mod feed;
mod files;
mod group;
mod header;
mod helpers;
mod live;
mod md;
mod message;
mod picker;
mod preview;
mod queue;
mod rows;
mod runs;
mod scenes;
#[cfg(test)]
mod tests;

pub(crate) use composer::sync_recording;
pub(crate) use group::sync_rules_draft;

use std::collections::{BTreeMap, HashMap, HashSet};

use rune::{Cx, El, Key, KeyEvent, Recorder, TextEdit, Tx, col};
use rune_kit::Kit;

use crate::app::App;

pub use scenes::SCENES;

/// Which popup of this page is open. One at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Popup {
    More,
    Model,
    History,
    Index,
    Pins,
    Shortcuts,
    Rename,
}

#[derive(Default)]
pub struct State {
    room: Room,
    citation: Option<md::Citation>,
}

/// The view state of one conversation.
#[derive(Default)]
pub(super) struct Room {
    /// The conversation this belongs to.
    id: String,
    /// Mirrors `Session::composer`, with a caret and an undo history.
    draft: TextEdit,
    popup: Option<Popup>,
    recall: Option<usize>,
    /// Highlighted row of the @ or / list, and whether Escape closed it.
    pick: usize,
    pick_closed: bool,
    expanded: bool,
    dragging: bool,
    /// The newest message when the reader scrolled up. `None` while at the bottom.
    away_from: Option<String>,
    /// First row on screen, for the turn index.
    top_row: Option<usize>,
    find: Option<Find>,
    index_query: TextEdit,
    history_query: TextEdit,
    rename: TextEdit,
    /// Mirrors `Session::team_rules_draft`.
    rules: TextEdit,
    copied: Option<(String, i64)>,
    confirm_regen: Option<String>,
    confirm_resend: bool,
    added_tasks: HashSet<String>,
    pinned_memory: HashSet<String>,
    /// Keys of opened disclosures: traces, step details, payloads, previews.
    open: HashSet<String>,
    dismissed_turn: Option<String>,
    dismissed_failure: Option<(String, u64)>,
    dismissed_held: bool,
    alternatives: bool,
    /// Approvals and cards just answered, until the given time.
    busy: HashMap<String, i64>,
    answers: HashMap<String, TextEdit>,
    secrets: HashMap<String, SecretField>,
    queue_edit: Option<(u64, TextEdit)>,
    model: ModelPick,
    /// `None` follows the work: open while something runs.
    jobs_open: Option<bool>,
    members_open: bool,
    /// The microphone recorder while a voice note is being captured in this
    /// conversation's composer.
    recorder: Option<Recorder>,
    /// The transcription error banner dismissed for this message.
    dismissed_transcript_err: Option<String>,
}

#[derive(Default)]
pub(super) struct Find {
    query: TextEdit,
    index: usize,
}

/// A value typed for the vault. The edit is secure: masked, never copied, wiped on drop.
pub(super) struct SecretField {
    edit: TextEdit,
    shown: bool,
}

impl Default for SecretField {
    fn default() -> Self {
        Self {
            edit: TextEdit::new("").secure(),
            shown: false,
        }
    }
}

#[derive(Default)]
pub(super) struct ModelPick {
    query: TextEdit,
    provider: Option<String>,
    index: usize,
    accounts: BTreeMap<String, String>,
}

thread_local! {
    /// What a conversation looks like before anything was touched in it.
    static BLANK: &'static Room = Box::leak(Box::default());
}

/// This conversation's view state, for views.
pub(super) fn room(s: &App) -> &Room {
    if s.ui.chat.room.id == s.session.conversation {
        &s.ui.chat.room
    } else {
        BLANK.with(|blank| *blank)
    }
}

/// This conversation's view state, for handlers.
pub(super) fn room_mut(s: &mut App) -> &mut Room {
    if s.ui.chat.room.id != s.session.conversation {
        s.ui.chat.room = Room {
            id: s.session.conversation.clone(),
            ..Room::default()
        };
    }
    &mut s.ui.chat.room
}

/// Takes the session's composer text into the room's editor, materializing the
/// room for the open conversation when there is none yet. Runs from the app's
/// frame poll before the view builds, and from handlers that replace the
/// composer text, so the box always shows and edits what the session holds.
///
/// The edit lens itself must stay a pure accessor: the runtime borrows it
/// several times around a single keystroke, and syncing here would wipe the
/// just-typed character before `on_change` carries it into the session.
pub(crate) fn sync_composer_draft(s: &mut App) {
    if s.ui.chat.room.id != s.session.conversation {
        room_mut(s);
    }
    if room(s).draft.text != s.session.composer {
        let text = s.session.composer.clone();
        room_mut(s).draft.replace_text(&text);
    }
}

/// Opens `popup`, or closes it when it is the open one.
pub(super) fn toggle_popup(s: &mut App, popup: Popup) {
    let room = room_mut(s);
    room.popup = (room.popup != Some(popup)).then_some(popup);
}

pub(super) fn close_popup(s: &mut App) {
    room_mut(s).popup = None;
}

/// Opens or closes the disclosure `key`.
pub(super) fn toggle_open(s: &mut App, key: &str) {
    let open = &mut room_mut(s).open;
    if !open.remove(key) {
        open.insert(key.to_owned());
    }
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    // Elapsed times and countdowns move once a second while a turn is alive.
    if live::ticking(s) {
        cx.wake_at_unix(helpers::now_ms() + 1_000);
    }
    // A recording's elapsed timer moves while the microphone is live.
    if composer::recording(s) {
        cx.wake_at_unix(helpers::now_ms() + 250);
    }
    let soonest = room(s)
        .copied
        .iter()
        .map(|(_, until)| *until)
        .chain(room(s).busy.values().copied())
        .filter(|until| *until > helpers::now_ms())
        .min();
    if let Some(until) = soonest {
        cx.wake_at_unix(until);
    }
    let window = cx.window_size();
    header::overlays(s, k, layer);
    group::overlay(s, k, layer);
    composer::suggestion_overlay(s, k, layer);
    preview::overlay(s, k, cx, layer);
    md::citation_overlay(s, k, cx, layer);

    let mut page = col()
        .key("chat")
        .w_full()
        .h_full()
        .min_h(0.0)
        .key_layer(on_key)
        .child(header::view(s, k, window.0, layer));
    if let Some(bar) = header::find_bar(s, k) {
        page = page.child(bar);
    }
    if let Some(strip) = header::pins_strip(s, k) {
        page = page.child(strip);
    }
    page.child(feed::view(s, k))
        .child(composer::dock(s, k, window.1))
}

/// Shortcuts that work wherever the focus is on this page.
fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if event.key == Key::Function(1) {
        toggle_popup(s, Popup::Shortcuts);
        return true;
    }
    if event.mods.cmd {
        return match event.key {
            Key::Command('f') => {
                header::open_find(s, tx);
                true
            }
            Key::Command('/') => {
                composer::focus(tx);
                true
            }
            Key::End => {
                feed::jump_to_latest(s, tx);
                true
            }
            _ => false,
        };
    }
    if event.key != Key::Escape {
        return false;
    }
    if room(s).find.is_some() {
        room_mut(s).find = None;
        return true;
    }
    composer::stop_with_escape(s)
}
