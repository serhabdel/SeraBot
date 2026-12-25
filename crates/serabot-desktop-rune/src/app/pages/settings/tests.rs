use rune::{Key, KeyEvent, Mods, Runtime};
use serabot_desktop::session::{SettingsSection, Theme};

use super::{Confirm, SCENES};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn scene(name: &str) -> Runtime<App> {
    let (_, set) = SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no scene {name}"));
    runtime(*set, (1280.0, 2400.0), Theme::Dark)
}

fn type_into(rt: &mut Runtime<App>, key: &str, value: &str) {
    press(rt, key);
    rt.paste(value);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
}

#[test]
fn every_scene_draws() {
    renders(SCENES);
}

#[test]
fn the_list_opens_each_group() {
    let mut rt = scene("settings");
    press(&mut rt, "settings-nav-Appearance");
    assert_eq!(
        rt.state.session.settings_section,
        SettingsSection::Appearance
    );
    assert!(shows(&rt, "Reduce motion"));
    press(&mut rt, "reduce-motion");
    assert!(rt.state.session.prefs.reduce_motion);
    press(&mut rt, "settings-nav-Notifications");
    let before = rt.state.session.prefs.notify_approvals;
    press(&mut rt, "notify-approvals");
    assert_ne!(rt.state.session.prefs.notify_approvals, before);
}

#[test]
fn members_and_audit_are_for_admins() {
    let rt = scene("settings");
    assert!(!shows(&rt, "Audit log"));
    let rt = scene("settings-members");
    assert!(shows(&rt, "Audit log"));
    assert!(shows(&rt, "EXAMPLE-CODE-1234"));
}

#[test]
fn search_narrows_the_list_and_enter_opens_the_first_hit() {
    let mut rt = scene("settings");
    type_into(&mut rt, "settings-search", "telegram");
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    assert_eq!(rt.state.session.settings_section, SettingsSection::Telegram);
    assert!(shows(&scene("settings-search"), "No setting matches"));
}

#[test]
fn signing_out_asks_first() {
    let mut rt = scene("settings");
    press(&mut rt, "Sign out");
    assert!(rt.state.ui.settings.confirm == Some(Confirm::SignOut));
    press(&mut rt, "Cancel");
    assert!(rt.state.ui.settings.confirm.is_none());
}

#[test]
fn typed_limits_show_the_save_bar_and_discard_clears_them() {
    let mut rt = scene("settings-chat");
    type_into(&mut rt, "input-Tool calls per turn", "55");
    assert!(shows(&rt, "Unsaved changes in Chat"));
    press(&mut rt, "bar-discard");
    assert!(!shows(&rt, "Unsaved changes in Chat"));
}

#[test]
fn a_limit_over_the_ceiling_is_refused_in_words() {
    let mut rt = scene("settings-chat");
    type_into(&mut rt, "input-Tool calls per turn", "5000");
    press(&mut rt, "bar-save");
    assert!(shows(&rt, "must be between 1 and 100"));
}

#[test]
fn critical_and_remembered_approvals() {
    let mut rt = scene("settings-safety");
    // Mail is never remembered; a page read can be, after a second press.
    let keys: Vec<_> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(!keys.iter().any(|k| k == "always-a1"));
    press(&mut rt, "always-a2");
    assert!(rt.state.ui.settings.confirm == Some(Confirm::AlwaysApprove("a2".into())));
    press(&mut rt, "Cancel");
    press(&mut rt, "revoke-g1");
    assert!(rt.state.ui.settings.confirm == Some(Confirm::RevokeStandingGrant("g1".into())));
}

#[test]
fn deleting_asks_first_and_reports_when_signed_out() {
    let mut rt = scene("settings-safety");
    press(&mut rt, "rule-delete-r1");
    assert!(rt.state.ui.settings.confirm == Some(Confirm::DeleteBoundary("r1".into())));
    press(&mut rt, "confirm-yes");
    assert!(shows(&rt, "You are not signed in"));
}

#[test]
fn a_custom_tool_opens_in_the_editor() {
    let mut rt = scene("settings-tools");
    press(&mut rt, "tool-edit-lookup_item");
    assert!(shows(&rt, "Run Test"));
    press(&mut rt, "Update Tool");
    assert!(shows(&rt, "Could not save the tool."));
}

#[test]
fn a_folder_can_be_limited_to_chosen_bots() {
    let mut rt = scene("settings-folders");
    press(&mut rt, "Only these bots");
    press(&mut rt, "bot-notes-scribe");
    let bots = &rt.state.session.local_folders[0].bots;
    assert!(
        matches!(bots, serabot_desktop::local_folders::BotScope::Only { bots } if bots == &["scribe"])
    );
    press(&mut rt, "remove-notes");
    press(&mut rt, "confirm-yes");
    assert!(rt.state.session.local_folders.is_empty());
}

#[test]
fn the_computer_card_opens_from_its_section() {
    let rt = scene("settings-computer");
    assert!(shows(&rt, "Computer control"));
    assert!(shows(&rt, "Let one bot see this PC"));
}

#[test]
fn the_start_dialog_shows_the_choice_without_starting_anything() {
    let mut rt = scene("settings-computer");
    // Open the dialog straight from state: no test presses Start, Stop or
    // Install, which would touch the real DeskDive on this PC.
    rt.state.ui.settings.computer.start_open = true;
    rt.invalidate();
    rt.frame(0.0);
    rt.frame(1.0);
    assert!(shows(&rt, "Start computer control"));
    assert!(shows(&rt, "View only"));
    assert!(shows(&rt, "5 minutes"));
}
