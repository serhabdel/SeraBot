//! Everything under the transcript: decisions that wait for the person, the queue, and
//! the box they write in.
//!
//! `Session::composer` holds the text, so a draft survives leaving the page. The box has
//! its own editor for the caret and undo; when the session's text changed elsewhere (a
//! suggestion, a sent message) the editor takes it over.
//!
//! Voice dictation records through the pinned Rune rev's `Recorder` (WASAPI on
//! Windows, no new dependency): the note is transcribed into `Session::composer`
//! as a draft and is never sent on its own. The Dioxus desktop records through
//! the WebView2 `MediaRecorder` API (`audio_capture.rs`) instead.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::{
    Align, El, Key, KeyEvent, LiveRegion, RecordFormat, Recorder, RecorderState, Side, TextEdit,
    Tx, col, row,
};
use rune_kit::{
    Button, ButtonVariant, Callout, IconButton, IconButtonVariant, Kit, ScrollBar as _, TextArea,
};
use serabot_desktop::chat_compose::{self, SlashAction};
use serabot_desktop::chat_failure::ChatAction;
use serabot_desktop::session::{Section, ToastTone};
use serabot_desktop::{Role, TaskStatus, teams};

use super::helpers::{self, COLUMN, button, ghost_icon, line, para};
use super::rows;
use super::{
    Popup, approvals, files, live, queue, room, room_mut, runs, sync_composer_draft, toggle_popup,
};
use crate::app::{App, icons};

const BOX: &str = "composer";
const PICKER: &str = "composer-suggestions";
/// The most a suggestion list shows at once.
const MAX_SUGGESTIONS: usize = 40;

pub fn focus(tx: &mut Tx) {
    tx.focus_in(BOX, "input", false);
}

fn awaiting(s: &App) -> bool {
    s.session
        .state
        .task
        .as_ref()
        .is_some_and(|task| task.status == TaskStatus::AwaitingApproval)
}

fn send_ready(s: &App) -> bool {
    let busy = s.session.uploading || s.session.upload_pending() > 0;
    chat_compose::can_submit(&s.session.composer, s.session.composer_files.len(), busy)
}

/// Escape stops the reply being written, unless a decision is what it waits for.
pub fn stop_with_escape(s: &mut App) -> bool {
    let stop = !s.session.state.stopping
        && chat_compose::escape_stops_run(s.session.any_run_active(), awaiting(s));
    if stop {
        s.session.stop_turn_or_runs();
    }
    stop
}

// The draft

/// The editor, holding what the session holds. A pure accessor: the runtime
/// borrows it several times around one edit, so it must never write — the
/// session text is synced in by [`sync_composer_draft`] before the view builds.
fn draft_mut(s: &mut App) -> &mut TextEdit {
    &mut room_mut(s).draft
}

fn draft(s: &App) -> Cow<'_, TextEdit> {
    let draft = &room(s).draft;
    if draft.text == s.session.composer {
        return Cow::Borrowed(draft);
    }
    let mut copy = draft.clone();
    copy.replace_text(&s.session.composer);
    Cow::Owned(copy)
}

fn edited(s: &mut App) {
    let room = room_mut(s);
    room.recall = None;
    room.pick = 0;
    room.pick_closed = false;
    room.confirm_regen = None;
    let text = room.draft.text.clone();
    let id = s.session.conversation.clone();
    s.session.drafts.store(&id, &text);
    s.session.composer = text;
}

fn sent(s: &mut App, tx: &mut Tx) {
    // The session cleared the composer on send or queue; the editor follows.
    sync_composer_draft(s);
    let room = room_mut(s);
    room.recall = None;
    room.away_from = None;
    room.dismissed_held = false;
    tx.scroll_to_bottom(rows::feed_key(&s.session.conversation));
    focus(tx);
}

fn submit(s: &mut App, tx: &mut Tx) {
    if !s.session.conversation_accepts_turns() || !send_ready(s) {
        return;
    }
    // While a reply runs this queues the message instead.
    s.session.send_or_queue();
    sent(s, tx);
}

// Suggestions after @ and /

#[derive(Clone)]
struct Suggestion {
    title: String,
    detail: String,
    /// The draft once this one is picked.
    next: String,
}

fn suggestions(s: &App) -> Option<(&'static str, Vec<Suggestion>)> {
    if room(s).pick_closed || room(s).recall.is_some() {
        return None;
    }
    let text = &s.session.composer;
    if let Some(query) = helpers::slash_query(text) {
        let mut out = Vec::new();
        for (command, detail, _) in chat_compose::slash_actions(&query) {
            out.push(Suggestion {
                title: format!("/{command}"),
                detail: helpers::plain(detail),
                next: format!("/{command}"),
            });
        }
        for (id, name, detail) in helpers::slash_skills(&s.session, &query) {
            out.push(Suggestion {
                title: name,
                detail,
                next: helpers::insert_slash_text(text, &id),
            });
        }
        for tool in helpers::slash_tools(&query) {
            out.push(Suggestion {
                title: helpers::capability_label(tool).unwrap_or(tool).to_owned(),
                detail: tool.to_owned(),
                next: helpers::insert_slash_text(text, tool),
            });
        }
        return Some(("Actions, skills and tools", out));
    }
    let query = helpers::mention_query(text)?;
    let mut out = Vec::new();
    for (id, name) in helpers::mention_bots(&s.session, &query) {
        out.push(Suggestion {
            next: helpers::insert_mention_text(text, &id),
            title: name,
            detail: format!("@{id}"),
        });
    }
    for id in helpers::mention_connectors(&s.session, &query) {
        out.push(Suggestion {
            next: helpers::insert_mention_text(text, &id),
            title: id,
            detail: "Connector".to_owned(),
        });
    }
    Some(("Bots and connectors", out))
}

fn pick(s: &mut App, tx: &mut Tx, next: String) {
    s.session.replace_composer(next);
    sync_composer_draft(s);
    let room = room_mut(s);
    room.pick = 0;
    room.pick_closed = true;
    focus(tx);
}

fn run_slash(s: &mut App, action: SlashAction) {
    s.session.replace_composer(String::new());
    sync_composer_draft(s);
    match action {
        SlashAction::NewChat => {
            if let Some(bot) = s.session.conversation_bot(&s.session.conversation) {
                s.session.new_bot_chat(bot);
            }
        }
        SlashAction::Memory => s.session.open_page(Section::Memory),
        SlashAction::Vault => s.session.open_page(Section::Vault),
        SlashAction::Attach => s.session.pick_attachments(),
        SlashAction::Stop => s.session.stop_turn(),
        SlashAction::Expand => {
            let room = room_mut(s);
            room.expanded = !room.expanded;
        }
    }
}

/// Up walks back through what was sent before, Down returns to the empty box.
fn recall(s: &mut App, older: bool) -> bool {
    let texts: Vec<String> = s
        .session
        .state
        .messages
        .iter()
        .filter(|m| m.role == Role::User && !m.content.trim().is_empty())
        .map(|m| m.content.clone())
        .collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let now = room(s).recall;
    let (index, text) = if older {
        chat_compose::recall_up(&texts, now)
    } else {
        chat_compose::recall_down(&texts, now)
    };
    if older && index.is_none() {
        return false;
    }
    s.session.replace_composer(text.unwrap_or_default());
    sync_composer_draft(s);
    room_mut(s).recall = index;
    true
}

fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let plain = !event.mods.shift && !event.mods.cmd && !event.mods.ctrl && !event.mods.alt;
    // Before the list, so one without a match cannot swallow Enter.
    if event.key == Key::Enter
        && plain
        && let Some(action) = chat_compose::parse_slash_action(&s.session.composer)
    {
        run_slash(s, action);
        return true;
    }
    if plain && let Some((_, list)) = suggestions(s).filter(|(_, list)| !list.is_empty()) {
        let last = list.len().min(MAX_SUGGESTIONS) - 1;
        let at = room(s).pick.min(last);
        match event.key {
            Key::Down | Key::Up => {
                let next = if event.key == Key::Down {
                    (at + 1).min(last)
                } else {
                    at.saturating_sub(1)
                };
                room_mut(s).pick = next;
                tx.scroll_into_view(format!("suggestion-{next}"));
                return true;
            }
            Key::Enter | Key::Tab => {
                pick(s, tx, list[at].next.clone());
                return true;
            }
            Key::Escape => {
                room_mut(s).pick_closed = true;
                return true;
            }
            _ => {}
        }
    }
    match event.key {
        Key::Up if plain && (s.session.composer.is_empty() || room(s).recall.is_some()) => {
            recall(s, true)
        }
        Key::Down if plain && room(s).recall.is_some() => recall(s, false),
        _ => false,
    }
}

/// The list above the box while an @ or / is being typed.
pub fn suggestion_overlay(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some((label, list)) = suggestions(s) else {
        return;
    };
    // A finished command is about to run; offering it again is noise.
    if chat_compose::parse_slash_action(&s.session.composer).is_some() {
        return;
    }
    let mut body = col()
        .key("suggestion-list")
        .role("listbox")
        .label(label)
        .w_full()
        .min_h(0.0)
        .shrink()
        .max_h(280.0)
        .scroll(rune::ScrollSpec::default())
        .padding(4.0);
    if list.is_empty() {
        body = body.child(para("Nothing matches.", k.ty.ui, k.c.text_muted).padding(10.0));
    }
    let active = room(s).pick.min(list.len().saturating_sub(1));
    for (index, item) in list.into_iter().take(MAX_SUGGESTIONS).enumerate() {
        let next = item.next;
        let mut content =
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(line(item.title, k.ty.ui, k.c.text_base));
        if !item.detail.is_empty() {
            content = content.child(line(item.detail, k.ty.small, k.c.text_muted).grow(1.0));
        }
        body = body.child(
            helpers::press_row(k, format!("suggestion-{index}"), index == active, content)
                .role("option")
                .focusable(false)
                .a11y_selected(index == active)
                .on_press(move |s: &mut App, tx: &mut Tx| pick(s, tx, next.clone())),
        );
    }
    layer.push(
        col()
            .key(PICKER)
            .anchored_fit(BOX, Side::Top, Align::Start, 6.0)
            .w(440.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_base)
            .clip_rounded(k.radius.lg)
            .child(body.scroll_bar(k)),
    );
}

// Dropped files

type Read = (Vec<(String, Vec<u8>)>, Vec<String>);

fn drop_files(s: &mut App, paths: &[PathBuf], tx: &mut Tx) {
    room_mut(s).dragging = false;
    if !s.session.conversation_accepts_turns() || paths.is_empty() {
        return;
    }
    let held = s.session.attachments_held();
    let paths = paths.to_vec();
    let answer = Arc::new(Mutex::new(None));
    let reply = Arc::clone(&answer);
    let spawned = std::thread::Builder::new()
        .name("serabot-drop".into())
        .spawn(move || {
            let read = read_files(held, &paths);
            *reply.lock().unwrap_or_else(PoisonError::into_inner) = Some(read);
        });
    if spawned.is_err() {
        s.session.refuse_files(vec![
            "The dropped files could not be read. Try the paperclip.".into(),
        ]);
        return;
    }
    collect(tx, s.session.conversation.clone(), answer);
}

/// Checks and reads dropped files. Runs off the interface thread.
fn read_files(held: chat_compose::Held, paths: &[PathBuf]) -> Read {
    let facts: Vec<(String, u64)> = paths
        .iter()
        .map(|path| {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            let size = std::fs::metadata(path)
                .ok()
                .filter(std::fs::Metadata::is_file)
                .map_or(0, |meta| meta.len());
            (name.unwrap_or_default(), size)
        })
        .collect();
    let sizes: Vec<(&str, u64)> = facts
        .iter()
        .map(|(name, size)| (name.as_str(), *size))
        .collect();
    let admission = chat_compose::admit_files(held, &sizes);
    let mut refused = admission.refused;
    let mut picked = Vec::new();
    for index in admission.accepted {
        let name = facts[index].0.clone();
        match std::fs::read(&paths[index]) {
            Ok(bytes) if !bytes.is_empty() => picked.push((name, bytes)),
            _ => refused.push(format!("{name}: could not read the dropped file.")),
        }
    }
    (picked, refused)
}

/// Hands the files to the session once they are read.
fn collect(tx: &mut Tx, conversation: String, answer: Arc<Mutex<Option<Read>>>) {
    tx.hold_frame(Duration::from_millis(100));
    tx.after_presented(move |s: &mut App, _, tx: &mut Tx| {
        let read = answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some((picked, refused)) = read else {
            collect(tx, conversation, answer);
            return;
        };
        if s.session.conversation != conversation {
            s.session.push_toast(
                ToastTone::Warn,
                "The dropped files were not attached because another chat was opened. Drop them again.",
            );
            return;
        }
        if !refused.is_empty() {
            s.session.refuse_files(refused);
        }
        if !picked.is_empty() {
            s.session.queue_files(picked);
        }
    });
}

// Voice dictation

/// True while a voice note is being captured: the mic button stops it and the
/// elapsed timer runs.
pub fn recording(s: &App) -> bool {
    room(s).recorder.as_ref().is_some_and(|rec| {
        matches!(
            rec.state(),
            RecorderState::Starting | RecorderState::Recording | RecorderState::Paused
        )
    })
}

/// The microphone button: start a recording, or stop the live one and send it
/// for transcription.
fn mic_press(s: &mut App) {
    let Some(rec) = room_mut(s).recorder.take() else {
        // Starting needs a conversation that accepts turns.
        if s.session.conversation_accepts_turns() {
            start_recording(s);
        }
        return;
    };
    match rec.state() {
        // Stop the live capture and transcribe what was said.
        RecorderState::Recording | RecorderState::Paused => stop_and_transcribe(s, &rec),
        // The permission question is still open: abandon the start.
        RecorderState::Starting => rec.cancel(),
        // A failure or an unplugged input: say why; the next press tries again.
        RecorderState::Failed(message) | RecorderState::Interrupted(message) => {
            s.session.state.transcript_error = Some(recorder_error_message(&message));
        }
        _ => start_recording(s),
    }
}

/// Start capturing a voice note in memory.
fn start_recording(s: &mut App) {
    // `to_memory` captures 16-bit WAV on every desktop platform (AAC is
    // file-only and cannot be held in memory), and the server accepts .wav.
    let rec = Recorder::to_memory();
    rec.start();
    match rec.state() {
        RecorderState::Failed(message) | RecorderState::Interrupted(message) => {
            s.session.state.transcript_error = Some(recorder_error_message(&message));
        }
        _ => {
            s.session.state.transcript_error = None;
            room_mut(s).recorder = Some(rec);
        }
    }
}

/// Stop the capture and send the note for transcription. The transcript lands
/// in the composer as a draft; it is never sent on its own.
fn stop_and_transcribe(s: &mut App, rec: &Recorder) {
    match rec.stop() {
        Ok(recording) => {
            // `to_memory` fills `bytes`; the path is the fallback.
            let bytes = recording
                .bytes
                .or_else(|| std::fs::read(&recording.path).ok())
                .unwrap_or_default();
            if bytes.is_empty() {
                s.session.state.transcript_error =
                    Some("The recording came back empty. Try again.".into());
                return;
            }
            // The extension matches the WAV format `to_memory` captures.
            let filename = format!("note.{}", RecordFormat::Wav.extension());
            s.session.transcribe_audio(filename, bytes);
        }
        Err(message) => s.session.state.transcript_error = Some(message),
    }
}

/// Discard the recording in progress without transcribing it.
fn cancel_recording(s: &mut App) {
    if let Some(rec) = room_mut(s).recorder.take() {
        rec.cancel();
    }
}

/// Recorder failures start lower case and have no final period, so they read
/// after a colon; shown on their own they start as a sentence.
fn recorder_error_message(message: &str) -> String {
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "The microphone could not be used.".to_owned(),
    }
}

/// Before the view builds: the microphone must not keep capturing while the
/// chat page is off screen, a recorder that failed or lost its input surfaces
/// as a transcription error, and a dismissed transcript error may show again
/// once the error has cleared. Returns true when something visible changed.
pub(crate) fn sync_recording(s: &mut App) -> bool {
    let mut changed = false;
    let chat_shown =
        s.session.section == Section::Chat && (s.session.state.connected || s.session.restarting);
    if !chat_shown && let Some(rec) = room_mut(s).recorder.take() {
        rec.cancel();
        changed = true;
    }
    let failure = room_mut(s)
        .recorder
        .as_ref()
        .and_then(|rec| match rec.state() {
            RecorderState::Failed(message) | RecorderState::Interrupted(message) => {
                Some(message.clone())
            }
            _ => None,
        });
    if let Some(message) = failure {
        room_mut(s).recorder = None;
        s.session.state.transcript_error = Some(recorder_error_message(&message));
        changed = true;
    }
    // Once the error has cleared, dismissing it is no longer in force.
    if s.session.state.transcript_error.is_none()
        && room_mut(s).dismissed_transcript_err.take().is_some()
    {
        changed = true;
    }
    changed
}

// The view

pub fn dock(s: &App, k: &Kit, window_height: f32) -> El {
    let mut dock = col()
        .key("dock")
        .w_full()
        .items_center()
        .gap(8.0)
        .px(20.0)
        .pb(10.0);
    let notices = notices(s, k);
    if !notices.is_empty() {
        let mut stack = col().w_full().gap(8.0);
        for notice in notices {
            stack = stack.child(notice);
        }
        dock = dock.child(
            col()
                .key("dock-notices")
                .w_full()
                .max_w(COLUMN)
                .max_h((window_height * 0.42).max(160.0))
                .scroll(rune::ScrollSpec::default())
                .child(stack)
                .scroll_bar(k),
        );
    }
    dock.child(writing_box(s, k).w_full().max_w(COLUMN))
        .child(footer(s, k).w_full().max_w(COLUMN))
}

/// The most urgent first, so a decision is never below the fold.
fn notices(s: &App, k: &Kit) -> Vec<El> {
    let mut out = approvals::view(s, k);
    out.extend(live::waiting_step(s, k));
    out.extend(stale_cards(s, k));
    out.extend(live::failed(s, k));
    out.extend(send_failure(s, k));
    out.extend(transcript_error(s, k));
    out.extend(transcribing(s, k));
    out.extend(held_draft(s, k));
    out.extend(secret_guard(s, k));
    out.extend(queue::panel(s, k));
    out.extend(runs::panels(s, k));
    out
}

/// Questions that could not be refreshed: the reader may be missing one.
fn stale_cards(s: &App, k: &Kit) -> Option<El> {
    s.session.state.cards_degraded.then(|| {
        Callout::neutral()
            .title("Some questions from your bots could not be refreshed")
            .action(button(k, "Reload", ButtonVariant::Neutral, |s| {
                s.session.refresh();
            }))
            .build(k)
            .key("stale-cards")
            .role("status")
    })
}

fn send_failure(s: &App, k: &Kit) -> Option<El> {
    let state = &s.session.state;
    let failure = state.chat_failure.as_ref()?;
    let mark = (failure.message.clone(), state.failure_attempt);
    if room(s).dismissed_failure.as_ref() == Some(&mark) {
        return None;
    }
    let action = match failure.action {
        ChatAction::Retry => Some(button(k, "Retry", ButtonVariant::Neutral, |s| {
            s.session.retry_send();
        })),
        ChatAction::Reconnect => Some(
            Button::new(if s.session.link_retrying {
                "Reconnecting…"
            } else {
                "Reconnect"
            })
            .variant(ButtonVariant::Neutral)
            .disabled(s.session.link_retrying)
            .on_press(|s: &mut App| s.session.retry_link())
            .build(k),
        ),
        ChatAction::OpenKeys => Some(button(
            k,
            "Open AI providers",
            ButtonVariant::Neutral,
            |s| s.session.open_page(Section::Providers),
        )),
        ChatAction::None => None,
    };
    let mut callout = Callout::danger()
        .title(helpers::plain(&failure.message))
        .on_close(move |s: &mut App| room_mut(s).dismissed_failure = Some(mark.clone()));
    if let Some(action) = action {
        callout = callout.action(action);
    }
    Some(callout.build(k).key("send-failure").role("alert"))
}

/// A transcription that could not finish: the note is kept for one retry.
fn transcript_error(s: &App, k: &Kit) -> Option<El> {
    let state = &s.session.state;
    let message = state.transcript_error.as_ref()?;
    if room(s).dismissed_transcript_err.as_deref() == Some(message.as_str()) {
        return None;
    }
    let mark = message.clone();
    let mut callout = Callout::danger()
        .title(helpers::plain(message))
        .on_close(move |s: &mut App| room_mut(s).dismissed_transcript_err = Some(mark.clone()));
    // A failed transcription can be sent again without recording the note twice.
    if s.session.last_audio.is_some() {
        callout = callout.action(button(
            k,
            "Retry transcription",
            ButtonVariant::Neutral,
            |s| {
                s.session.retry_transcribe();
            },
        ));
    }
    Some(callout.build(k).key("transcript-error").role("alert"))
}

/// "Transcribing voice note…" while the server works on the last recording.
fn transcribing(s: &App, k: &Kit) -> Option<El> {
    s.session.state.transcript_loading.then(|| {
        para("Transcribing voice note…", k.ty.small, k.c.text_muted)
            .role("status")
            .live_region(LiveRegion::Polite)
    })
}

fn held_draft(s: &App, k: &Kit) -> Option<El> {
    s.session.state.held_draft.as_ref()?;
    if room(s).dismissed_held {
        return None;
    }
    Some(
        Callout::warning()
            .title("That message may have reached SeraBot")
            .description(
                "Check the transcript first. The text is kept here if you want it back in the box.",
            )
            .action(
                row()
                    .flex_wrap()
                    .gap(8.0)
                    .child(button(k, "Put it back", ButtonVariant::Neutral, |s| {
                        s.session.restore_held_draft();
                        sync_composer_draft(s);
                    }))
                    .child(button(k, "Check transcript", ButtonVariant::Ghost, |s| {
                        s.session.retry_history();
                    })),
            )
            .on_close(|s: &mut App| room_mut(s).dismissed_held = true)
            .build(k)
            .key("held-draft"),
    )
}

fn secret_guard(s: &App, k: &Kit) -> Option<El> {
    let found = chat_compose::detect_sensitive_draft(&s.session.composer)?;
    Some(
        Callout::warning()
            .title(format!("This looks like a secret ({})", found.summary()))
            .description("Never send passwords or keys in a chat. Keep them in the vault instead.")
            .action(
                row()
                    .flex_wrap()
                    .gap(8.0)
                    .child(
                        Button::new("Redact before sending")
                            .variant(ButtonVariant::Neutral)
                            .on_press(|s: &mut App, tx: &mut Tx| {
                                let safe =
                                    chat_compose::redact_sensitive_draft(&s.session.composer);
                                s.session.replace_composer(safe);
                                sync_composer_draft(s);
                                focus(tx);
                            })
                            .build(k),
                    )
                    .child(button(k, "Open the vault", ButtonVariant::Ghost, |s| {
                        s.session.open_page(Section::Vault);
                    })),
            )
            .build(k)
            .key("secret-guard")
            .role("alert"),
    )
}

fn writing_box(s: &App, k: &Kit) -> El {
    let accepts = s.session.conversation_accepts_turns();
    let expanded = room(s).expanded;
    let dragging = room(s).dragging;
    let name = live::active_name(s);
    let edit = draft(s);
    let input = TextArea::new(&edit)
        .plain()
        .auto_grow(if expanded { 12 } else { 1 }, if expanded { 16 } else { 8 })
        .width(None)
        .label("Message")
        .placeholder(if accepts {
            format!("Message {name}")
        } else {
            "This conversation is read-only".to_owned()
        })
        .disabled(!accepts)
        .scroll_bar(true)
        .return_inserts_newline(!s.session.prefs.enter_sends)
        .on_edit(draft_mut)
        .on_change(|s: &mut App, _: &mut Tx| edited(s))
        .on_submit(submit)
        .on_key_preview(on_key)
        .on_blur(|s: &mut App, _: &mut Tx| s.session.persist_composer_state())
        .build(k)
        .key("composer-text")
        .w_full();
    let mut shell = col()
        .key(BOX)
        .w_full()
        .gap(6.0)
        .px(12.0)
        .pt(10.0)
        .pb(8.0)
        .radius(k.radius.xl)
        .fill(k.c.layer_01)
        .border(
            if dragging { 2.0 } else { 1.0 },
            if dragging {
                k.c.border_focus
            } else {
                k.c.border_base
            },
        )
        .on_drop_files(drop_files)
        .on_drop_hover(|s: &mut App, over, _| {
            let over = over && s.session.conversation_accepts_turns();
            room_mut(s).dragging = over;
        });
    if dragging {
        shell = shell.child(line(
            "Drop files to attach them",
            k.ty.ui_medium,
            k.c.text_accent,
        ));
    }
    if let Some(held) = files::held(s, k) {
        shell = shell.child(held);
    }
    shell = shell.child(input);
    let chars = s.session.composer.chars().count();
    if let Some(note) = chat_compose::length_message(chars) {
        let over = chars > chat_compose::MAX_TEXT_CHARS;
        let mut count = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .role("status")
            .child(para(
                helpers::plain(&note),
                k.ty.small,
                if over { k.c.danger.fg } else { k.c.text_muted },
            ));
        if over {
            count = count.child(button(k, "Attach as file", ButtonVariant::Neutral, |s| {
                s.session.attach_composer_as_file();
            }));
        }
        shell = shell.child(count);
    }
    shell.child(tools(s, k, accepts, expanded))
}

fn tools(s: &App, k: &Kit, accepts: bool, expanded: bool) -> El {
    let icon = |glyph, label: &str| {
        IconButton::new(glyph)
            .label(label.to_owned())
            .help(label.to_owned())
            .variant(IconButtonVariant::Ghost)
            .side(32.0)
    };
    let recording = recording(s);
    let mut bar = row()
        .w_full()
        .items_center()
        .gap(4.0)
        // Voice dictation: one button records, then stops and transcribes.
        .child(
            icon(
                &icons::MIC,
                if recording {
                    "Stop recording"
                } else {
                    "Record a voice note"
                },
            )
            .help(if recording {
                "Stop recording and transcribe the note into the box"
            } else {
                "Record a voice note: it is transcribed into the box as a draft"
            })
            // A live recording must stay stoppable even if the chat turns
            // read-only underneath it.
            .disabled(!accepts && !recording)
            .expanded(recording)
            .on_press(mic_press)
            .build(k)
            .key("mic"),
        );
    if recording {
        let secs = room(s)
            .recorder
            .as_ref()
            .map_or(0.0, |rec| rec.elapsed().max(0.0)) as u64;
        bar = bar
            .child(
                para(
                    format!("Recording {}:{:02}", secs / 60, secs % 60),
                    k.ty.small,
                    k.c.text_muted,
                )
                .role("timer")
                .live_region(LiveRegion::Polite),
            )
            .child(
                icon(&icons::X, "Cancel recording")
                    .help("Discard the recording without transcribing")
                    .on_press(cancel_recording)
                    .build(k)
                    .key("mic-cancel"),
            );
    }
    bar = bar
        .child(
            icon(&icons::PAPERCLIP, "Attach files")
                .help("Attach files: images, PDF, Office or text, up to 25 MB")
                .disabled(!accepts)
                .on_press(|s: &mut App| s.session.pick_attachments())
                .build(k)
                .key("attach"),
        )
        .child(
            icon(
                if expanded {
                    &icons::MINIMIZE
                } else {
                    &icons::MAXIMIZE
                },
                if expanded {
                    "Make the box smaller"
                } else {
                    "Make the box bigger"
                },
            )
            .on_press(|s: &mut App, tx: &mut Tx| {
                let room = room_mut(s);
                room.expanded = !room.expanded;
                focus(tx);
            })
            .build(k)
            .key("expand"),
        );
    if let Some(members) = members(s, k) {
        bar = bar.child(members);
    }
    bar = bar.child(row().grow(1.0));
    if awaiting(s) {
        return bar.child(
            para(
                "Waiting for your approval. Decline it to stop.",
                k.ty.small,
                k.c.text_muted,
            )
            .role("status")
            .live_region(LiveRegion::Polite),
        );
    }
    let active = s.session.any_run_active();
    let ready = send_ready(s);
    if active && ready && s.session.main_run_active() {
        let full = s.session.queue.len() >= chat_compose::MAX_QUEUED;
        bar = bar.child(
            Button::new("Queue")
                .variant(ButtonVariant::Ghost)
                .help("Sent when this reply is done")
                .disabled(!accepts || full)
                .on_press(|s: &mut App, tx: &mut Tx| {
                    s.session.queue_composer();
                    sync_composer_draft(s);
                    focus(tx);
                })
                .build(k)
                .key("queue-message"),
        );
    }
    // One place for one button: Send while idle, Stop while a reply runs.
    bar.child(if active {
        let stopping = s.session.state.stopping;
        Button::new(if stopping { "Stopping…" } else { "Stop" })
            .icon(&icons::STOP)
            .variant(ButtonVariant::Neutral)
            .help("Stop the reply (Esc)")
            .disabled(stopping)
            .on_press(|s: &mut App| s.session.stop_turn_or_runs())
            .build(k)
            .key("stop")
    } else {
        Button::new("Send")
            .icon(&icons::SEND)
            .variant(ButtonVariant::Submit)
            .disabled(!s.session.state.can_send() || !ready || !accepts)
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.session.submit();
                sent(s, tx);
            })
            .build(k)
            .key("send")
    })
}

/// Who reads this group.
fn talking_to(s: &App) -> Vec<String> {
    let state = &s.session.state;
    let members = state
        .team
        .as_ref()
        .map(teams::member_ids)
        .unwrap_or_default();
    if !members.is_empty() {
        return members;
    }
    state
        .listed_bots
        .iter()
        .filter(|bot| bot.enabled)
        .map(|bot| bot.id.clone())
        .take(5)
        .collect()
}

fn members(s: &App, k: &Kit) -> Option<El> {
    if !matches!(s.session.conversation_kind(), Some("group" | "room")) {
        return None;
    }
    let ids = talking_to(s);
    if ids.is_empty() {
        return None;
    }
    let open = room(s).members_open;
    let label = if open {
        ids.iter()
            .map(|id| s.session.bot_display_name(id))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        format!("Talking to {}", ids.len())
    };
    Some(
        Button::new(label)
            .variant(ButtonVariant::GhostMuted)
            .expanded(open)
            .help(if open { "Hide members" } else { "Show members" })
            .on_press(|s: &mut App| {
                let room = room_mut(s);
                room.members_open = !room.members_open;
            })
            .build(k)
            .shrink()
            .min_w(0.0)
            .key("members"),
    )
}

/// How to send, and how full the bot's context is.
fn footer(s: &App, k: &Kit) -> El {
    let mut out = row().w_full().items_center().gap(8.0).px(4.0).child(line(
        chat_compose::composer_hint(s.session.prefs.enter_sends),
        k.ty.small,
        k.c.text_faint,
    ));
    out = out.child(row().grow(1.0));
    if let Some(context) = s.session.state.turns.latest_context()
        && let Some(percent) = context.percent
    {
        let window = context.window.map_or_else(
            || "an unknown limit".to_owned(),
            |w| chat_compose::group_thousands(usize::try_from(w).unwrap_or(usize::MAX)),
        );
        out = out.child(
            para(
                format!("Context {percent}% full"),
                k.ty.small,
                if percent >= 80 {
                    k.c.warning.fg
                } else {
                    k.c.text_faint
                },
            )
            .help(format!(
                "The latest turn used about {} characters. The window is {window} tokens.",
                chat_compose::group_thousands(
                    usize::try_from(context.prompt_chars_est).unwrap_or(usize::MAX)
                )
            )),
        );
    }
    out.child(
        ghost_icon(k, &icons::DOTS, "Keyboard shortcuts", |s| {
            toggle_popup(s, Popup::Shortcuts);
        })
        .key("shortcuts"),
    )
}
