use rune::{Key, KeyEvent, Mods, Runtime};
use serabot_desktop::session::{Section, Theme};
use serabot_desktop::{MailMessageInfo, MailStatus};

use super::actions::{self, UndoKind};
use super::jobs::answer;
use super::scenes::{inbox, open};
use super::{SCENES, Sheet, compose, logic::Seed};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

const SIZE: (f32, f32) = (1280.0, 820.0);

fn rt(scene: fn(&mut App)) -> Runtime<App> {
    runtime(scene, SIZE, Theme::Dark)
}

fn key(rt: &mut Runtime<App>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0);
}

fn called(rt: &Runtime<App>, name: &str) -> bool {
    rt.state.ui.mail.jobs.log.contains(&name)
}

fn uids(rt: &Runtime<App>) -> Vec<u32> {
    rt.state.ui.mail.messages.iter().map(|m| m.uid).collect()
}

#[test]
fn every_scene_draws() {
    renders(SCENES);
}

#[test]
fn no_mailbox_leads_to_setup() {
    let mut rt = rt(|app| {
        inbox(app);
        app.ui.mail.status = Some(MailStatus::default());
    });
    assert!(shows(&rt, "Connect your mailbox"));
    press(&mut rt, "Connect mailbox");
    assert_eq!(rt.state.session.section, Section::Integrations);
}

#[test]
fn opening_a_message_marks_it_read_and_never_asks_for_remote_content() {
    let mut rt = rt(|app| inbox(app));
    press(&mut rt, "mail-row-41");
    assert!(called(&rt, "mail_message"));
    rt.update(|app, tx| {
        let mut msg = app.ui.mail.messages[0].clone();
        msg.body = "<script>alert(1)</script> Hello".into();
        answer::<MailMessageInfo>(app, tx, "mail_message", Ok(msg));
    });
    rt.frame(1.0);
    assert!(called(&rt, "mail_flag"));
    assert!(!super::logic::is_unread(&rt.state.ui.mail.messages[0]));
    // Markup in a body is shown as text, never interpreted.
    assert!(shows(&rt, "<script>alert(1)</script> Hello"));
}

#[test]
fn a_refused_flag_change_rolls_back() {
    let mut rt = rt(|app| inbox(app));
    rt.update(|app, _| actions::set_flags(app, vec![41], None, Some(true), None));
    assert!(super::logic::is_starred(&rt.state.ui.mail.messages[0]));
    rt.update(|app, tx| answer::<()>(app, tx, "mail_flag", Err("offline".into())));
    assert!(!super::logic::is_starred(&rt.state.ui.mail.messages[0]));
}

#[test]
fn delete_waits_for_undo_and_undo_brings_the_row_back() {
    let mut rt = rt(|app| inbox(app));
    rt.update(|app, _| actions::delete(app, vec![39]));
    rt.frame(1.0);
    assert_eq!(uids(&rt), vec![41, 40, 33]);
    assert!(shows(&rt, "Moved to Trash"));
    // Queued behind the Undo window, as a move to Trash rather than a delete.
    assert!(called(&rt, "mail_move"));
    assert!(!called(&rt, "mail_delete"));
    press(&mut rt, "Undo");
    assert_eq!(uids(&rt), vec![41, 40, 39, 33]);
    assert!(rt.state.ui.mail.undo.is_none());
}

#[test]
fn deleting_from_trash_is_for_good_and_says_so() {
    let mut rt = rt(|app| {
        inbox(app);
        app.ui.mail.folder = "Trash".into();
    });
    rt.update(|app, _| actions::delete(app, vec![39]));
    rt.frame(1.0);
    assert!(shows(&rt, "Deleted for good"));
    assert!(called(&rt, "mail_delete"));
}

#[test]
fn a_failed_move_restores_the_row() {
    let mut rt = rt(|app| inbox(app));
    rt.update(|app, _| actions::archive(app, vec![39]));
    rt.update(|app, tx| answer::<()>(app, tx, "mail_move", Err("offline".into())));
    assert_eq!(uids(&rt), vec![41, 40, 39, 33]);
}

#[test]
fn keyboard_shortcuts_reach_the_list() {
    let mut rt = rt(|app| inbox(app));
    key(&mut rt, Key::Text("j".into()));
    assert!(called(&rt, "mail_message"), "j opens the first message");
    key(&mut rt, Key::Text("?".into()));
    assert_eq!(rt.state.ui.mail.sheet, Some(Sheet::Shortcuts));
}

#[test]
fn the_compose_shortcut_opens_a_message_and_typing_does_not_trigger_it() {
    let mut rt = rt(|app| inbox(app));
    key(&mut rt, Key::Text("c".into()));
    assert!(rt.state.ui.mail.compose.is_some());
    key(&mut rt, Key::Text("#".into()));
    assert_eq!(uids(&rt).len(), 4);
}

#[test]
fn sending_needs_a_recipient_and_holds_for_undo() {
    let mut rt = rt(|app| inbox(app));
    rt.update(|app, _| {
        compose::start(app, Seed::empty());
        compose::send(app);
    });
    rt.frame(1.0);
    assert!(shows(&rt, "Enter at least one recipient."));
    assert!(!called(&rt, "mail_send"));
    rt.update(|app, _| {
        let c = app.ui.mail.compose.as_mut().expect("compose");
        c.to.input = rune::TextEdit::new("not-an-address".to_owned());
        compose::send(app);
    });
    assert!(!called(&rt, "mail_send"));
    rt.update(|app, _| {
        let c = app.ui.mail.compose.as_mut().expect("compose");
        c.to.input = rune::TextEdit::new("rana@example.invalid".to_owned());
        compose::send(app);
    });
    assert!(called(&rt, "mail_send"));
    rt.update(|app, tx| answer::<Option<String>>(app, tx, "mail_send", Ok(Some("s9".into()))));
    rt.frame(1.0);
    assert!(rt.state.ui.mail.compose.is_none());
    assert!(matches!(
        rt.state.ui.mail.undo.as_ref().map(|u| &u.kind),
        Some(UndoKind::Send { .. })
    ));
    press(&mut rt, "Undo");
    assert!(called(&rt, "mail_cancel_scheduled"));
}

#[test]
fn unsubscribe_needs_a_second_press() {
    let mut rt = rt(|app| {
        inbox(app);
        open(app);
    });
    press(&mut rt, "Unsubscribe");
    assert!(!called(&rt, "mail_unsubscribe"));
    press(&mut rt, "Send request");
    assert!(called(&rt, "mail_unsubscribe"));
}

#[test]
fn ask_bot_fills_the_chat_box_and_sends_nothing() {
    let mut rt = rt(|app| {
        inbox(app);
        open(app);
    });
    press(&mut rt, "Ask bot");
    press(&mut rt, "Summarize");
    assert_eq!(rt.state.session.section, Section::Chat);
    assert!(rt.state.session.composer.contains("UID: 41"));
    assert!(rt.state.ui.mail.jobs.log.is_empty());
}

#[test]
fn snoozing_hides_the_row_and_offers_undo() {
    let mut rt = rt(|app| inbox(app));
    rt.update(|app, _| actions::snooze(app, vec![39], 1_900_000_000, "Monday".into()));
    assert_eq!(uids(&rt), vec![41, 40, 33]);
    rt.update(|app, tx| answer::<()>(app, tx, "mail_snooze", Ok(())));
    rt.frame(1.0);
    assert!(shows(&rt, "Snoozed until Monday"));
    press(&mut rt, "Undo");
    assert!(called(&rt, "mail_unsnooze"));
    assert_eq!(uids(&rt), vec![41, 40, 39, 33]);
}
