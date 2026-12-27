use std::time::Instant;

use rune::Runtime;
use serabot_desktop::ApprovalDecision;
use serabot_desktop::activity::Activity;
use serabot_desktop::session::Theme;
use serde_json::json;

use super::live::{Inputs, Live, derive};
use super::*;
use crate::app::Scene;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> Runtime<App> {
    let (_, scene): &Scene = SCENES
        .iter()
        .find(|(known, _)| *known == name)
        .expect("a scene of this page");
    runtime(*scene, (1280.0, 820.0), Theme::Dark)
}

fn has(rt: &Runtime<App>, name: &str) -> bool {
    rt.elements().iter().any(|e| {
        !e.exiting && (e.key.as_deref() == Some(name) || e.accessible_name.as_deref() == Some(name))
    })
}

#[test]
fn every_scene_fits() {
    renders(SCENES);
}

#[test]
fn nothing_is_approved_before_a_press() {
    let mut rt = open("chat-approval");
    assert!(shows(&rt, "Critical risk"));
    assert!(!rt.state.ui.chat.room.busy.contains_key("ap1"));
    // The payload is folded until asked for, and there is no standing approval.
    assert!(!shows(&rt, "\"subject\""));
    assert!(!has(&rt, ApprovalDecision::Always.label()));
    press(&mut rt, "decline-ap1");
    assert!(rt.state.ui.chat.room.busy.contains_key("ap1"));
}

#[test]
fn the_running_reply_offers_stop_and_not_send() {
    let rt = open("chat-running");
    assert!(has(&rt, "stop"));
    assert!(!has(&rt, "send"));
    assert!(has(&rt, "queue-message"));
    assert_eq!(rt.state.session.queue.len(), 1);
}

#[test]
fn queueing_empties_the_box() {
    let mut rt = open("chat-running");
    press(&mut rt, "queue-message");
    assert_eq!(rt.state.session.queue.len(), 2);
    assert!(rt.state.session.composer.is_empty());
}

#[test]
fn an_idea_fills_the_box_and_sends_nothing() {
    let mut rt = open("chat-empty");
    press(&mut rt, "idea-0");
    assert!(!rt.state.session.composer.is_empty());
    assert!(rt.state.session.state.messages.is_empty());
}

#[test]
fn the_composer_offers_a_voice_note_button() {
    let rt = open("chat-empty");
    assert!(has(&rt, "mic"));
    assert!(has(&rt, "Record a voice note"));
    assert!(!has(&rt, "mic-cancel"));
}

#[test]
fn a_voice_note_records_then_transcribes() {
    let mut rt = open("chat-empty");
    press(&mut rt, "mic");
    // The headless runtime records from a fake microphone: the elapsed timer
    // and the cancel button appear, and the mic becomes a stop button.
    assert!(has(&rt, "Stop recording"));
    assert!(has(&rt, "mic-cancel"));
    assert!(shows(&rt, "Recording 0:"));
    press(&mut rt, "mic");
    // Stopping keeps the note for one retry, named for the WAV format the
    // recorder captured. With no credentials the request rolls back: nothing
    // is sent and no transcript lands.
    let (filename, bytes) = rt
        .state
        .session
        .last_audio
        .as_ref()
        .expect("the recorded note is kept for one retry");
    assert_eq!(filename.as_str(), "note.wav");
    assert!(!bytes.is_empty());
    assert!(!rt.state.session.state.transcript_loading);
    assert!(rt.state.session.state.messages.is_empty());
    assert!(has(&rt, "Record a voice note"));
}

#[test]
fn cancelling_a_voice_note_transcribes_nothing() {
    let mut rt = open("chat-empty");
    press(&mut rt, "mic");
    press(&mut rt, "mic-cancel");
    assert!(rt.state.session.last_audio.is_none());
    assert!(!rt.state.session.state.transcript_loading);
    assert!(rt.state.session.state.transcript_error.is_none());
    assert!(has(&rt, "Record a voice note"));
}

#[test]
fn the_transcribing_indicator_shows_while_loading() {
    let mut rt = open("chat-empty");
    rt.state.session.state.transcript_loading = true;
    rt.invalidate();
    rt.frame(0.0);
    assert!(shows(&rt, "Transcribing voice note"));
}

#[test]
fn a_failed_transcription_offers_a_retry_while_the_note_is_kept() {
    let mut rt = open("chat-empty");
    rt.state.session.last_audio = Some(("note.wav".into(), vec![1, 2, 3]));
    rt.state.session.state.transcript_error =
        Some("The server could not transcribe the note.".into());
    rt.invalidate();
    rt.frame(0.0);
    assert!(shows(&rt, "The server could not transcribe the note."));
    assert!(has(&rt, "Retry transcription"));
    // The retry clears the error; with no credentials it rolls back.
    rt.state.session.retry_transcribe();
    assert!(rt.state.session.state.transcript_error.is_none());
    rt.invalidate();
    rt.frame(0.0);
    assert!(!shows(&rt, "The server could not transcribe the note."));
}

#[test]
fn a_dismissed_transcription_error_stays_hidden() {
    let mut rt = open("chat-empty");
    let message = "The server could not transcribe the note.";
    rt.state.session.state.transcript_error = Some(message.into());
    room_mut(&mut rt.state).dismissed_transcript_err = Some(message.into());
    rt.invalidate();
    rt.frame(0.0);
    assert!(!shows(&rt, message));
}

#[test]
fn typing_reaches_the_session_and_suggestions_complete_it() {
    let mut rt = open("chat-suggestions");
    assert!(shows(&rt, "Ledger"));
    press(&mut rt, "suggestion-1");
    assert_eq!(rt.state.session.composer, "Ask @analyst ");
    assert!(!has(&rt, "suggestion-1"));
}

/// Types into the focused composer the way a keyboard would.
fn type_text(rt: &mut Runtime<App>, text: &str) {
    for ch in text.chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
        rt.frame(0.0);
    }
}

#[test]
fn typing_in_the_box_reaches_the_session() {
    let mut rt = open("chat-empty");
    press(&mut rt, "composer-text");
    type_text(&mut rt, "hi");
    assert_eq!(rt.state.session.composer, "hi");
    assert_eq!(room(&rt.state).draft.text, "hi");
    // The view shows what was typed.
    assert!(shows(&rt, "hi"));
}

#[test]
fn typing_after_an_external_replace_reaches_the_session() {
    // A restored draft or a picked suggestion replaces the session text; the
    // frame poll carries it into the room's editor before the next keystroke.
    let mut rt = open("chat-empty");
    rt.state.session.replace_composer("Ask @".into());
    rt.invalidate();
    rt.frame(0.0);
    assert_eq!(room(&rt.state).draft.text, "Ask @");
    press(&mut rt, "composer-text");
    type_text(&mut rt, "x");
    assert_eq!(rt.state.session.composer.len(), "Ask @".len() + 1);
    assert!(
        rt.state.session.composer.contains('x'),
        "typed text was lost"
    );
}

#[test]
fn regenerating_over_a_draft_asks_first() {
    let mut rt = open("chat");
    rt.state.session.replace_composer("half a thought".into());
    press(&mut rt, "regenerate-m4");
    assert!(shows(&rt, "Replace draft?"));
    assert_eq!(rt.state.session.composer, "half a thought");
}

#[test]
fn sending_again_after_an_unknown_outcome_takes_two_presses() {
    let mut rt = open("chat-review");
    press(&mut rt, "Send again");
    assert!(shows(&rt, "Send it again anyway"));
    assert!(rt.state.ui.chat.room.confirm_resend);
}

#[test]
fn a_draft_and_open_parts_belong_to_one_chat() {
    let mut rt = open("chat-find");
    assert!(room(&rt.state).find.is_some());
    rt.state.session.conversation = "dir:writer".into();
    assert!(room(&rt.state).find.is_none());
    assert_eq!(room_mut(&mut rt.state).id, "dir:writer");
}

#[test]
fn the_menu_opens_rename_only_where_a_chat_has_its_own_name() {
    let mut rt = open("chat");
    press(&mut rt, "chat-more");
    assert_eq!(room(&rt.state).popup, Some(Popup::More));
    assert!(shows(&rt, "Copy chat as Markdown"));
    assert!(!shows(&rt, "Rename"));
}

#[test]
fn citations_split_at_the_last_colon() {
    assert_eq!(md::parse_citation("doc:a:7"), Some(("doc:a".into(), 7)));
    for bad in ["doc", "doc:", ":3", "doc:-1", "a b:1", "doc:x"] {
        assert_eq!(md::parse_citation(bad), None, "{bad}");
    }
}

#[test]
fn notes_become_quotes_outside_code() {
    let source = "Hi\n:::hand\nbuy tea\n:::\n```\n:::hand\n```";
    let shown = md::unfold_notes(source, true, false);
    assert!(shown.contains("> buy tea"));
    assert!(shown.ends_with("```\n:::hand\n```"));
    assert!(!md::unfold_notes(source, false, false).contains("> buy tea"));
    // An unclosed note is a note only while it is still arriving.
    assert!(md::unfold_notes(":::hand\nbuy", true, true).contains("> buy"));
    assert_eq!(
        md::unfold_notes(":::hand\nbuy", true, false),
        ":::hand\nbuy"
    );
}

fn inputs(activity: &Activity) -> Inputs<'_> {
    Inputs {
        activity,
        waiting_line: None,
        waiting_reason: None,
        failover: None,
        delegate: None,
        needs_review: false,
        streaming_reply: false,
        now: Instant::now(),
    }
}

#[test]
fn the_live_card_shows_the_most_urgent_thing() {
    let mut activity = Activity::default();
    let step = |call: &str, phase: &str| {
        json!({"task_id": "t", "call_id": call, "phase": phase, "label": "reading a file",
               "icon": "file", "tool": "document_index", "approval_id": "ap9"})
    };
    assert!(matches!(derive(inputs(&activity)), Live::Thinking { .. }));
    activity.apply("turn.step", &step("a", "done"));
    activity.apply("turn.step", &step("b", "running"));
    let Live::Tool { position, .. } = derive(inputs(&activity)) else {
        panic!("a running step is a tool line");
    };
    assert_eq!(position, "Step 2 of 2");
    let delegating = Inputs {
        delegate: Some(("Ledger".into(), 2)),
        ..inputs(&activity)
    };
    assert!(matches!(
        derive(delegating),
        Live::Delegating { count: 2, .. }
    ));
    let switched = Inputs {
        failover: Some(("A".into(), "B".into())),
        delegate: Some(("Ledger".into(), 1)),
        ..inputs(&activity)
    };
    assert!(matches!(derive(switched), Live::Failover { .. }));
    let waiting = Inputs {
        waiting_line: Some("Waiting".into()),
        failover: Some(("A".into(), "B".into())),
        ..inputs(&activity)
    };
    assert!(matches!(derive(waiting), Live::WaitingModel { .. }));
    activity.apply("turn.step", &step("c", "waiting_approval"));
    assert!(matches!(derive(inputs(&activity)), Live::Approval { .. }));
    let review = Inputs {
        needs_review: true,
        ..inputs(&activity)
    };
    assert_eq!(derive(review), Live::NeedsReview);
}

#[test]
fn a_finished_step_with_text_arriving_is_writing() {
    let mut activity = Activity::default();
    activity.apply(
        "turn.step",
        &json!({"task_id": "t", "call_id": "a", "phase": "done", "label": "reading", "icon": "file"}),
    );
    let writing = Inputs {
        streaming_reply: true,
        ..inputs(&activity)
    };
    assert_eq!(derive(writing), Live::Writing { steps: 1 });
}

#[test]
fn cached_bot_images_render_as_image_tiles() {
    let mut rt = open("chat-empty");
    let data_url =
        serabot_desktop::avatars::image_data_url("bot-analyst", &std::collections::BTreeMap::new())
            .expect("a bundled synthetic avatar")
            .to_owned();
    rt.state.session.state.avatars.insert(
        serabot_desktop::avatars::AvatarTarget::Bot("main".into()).key(),
        serabot_desktop::avatars::AvatarImage {
            version: Some("test".into()),
            data_url: Some(data_url),
        },
    );
    rt.invalidate();
    for frame in 0..30 {
        rt.frame(2.0 + frame as f64 / 60.0);
    }
    assert!(
        rt.elements().iter().any(|element| {
            !element.exiting && element.test_id.as_deref() == Some("avatar-image")
        })
    );
}
