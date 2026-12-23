use rune::{Runtime, TextEdit};
use serabot_desktop::session::Theme;

use super::editor::line_start;
use super::lsp::zero_based;
use super::{Confirm, SCENES};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> Runtime<App> {
    let scene = SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .expect("scene")
        .1;
    runtime(scene, (1280.0, 820.0), Theme::Dark)
}

#[test]
fn the_page_draws() {
    renders(SCENES);
}

#[test]
fn deleting_a_file_asks_first() {
    let mut rt = open("projects");
    press(&mut rt, "file-delete");
    assert!(shows(&rt, "Delete this file?"));
    press(&mut rt, "confirm-cancel");
    assert!(rt.state.ui.projects.confirm.is_none());
    assert_eq!(rt.state.ui.projects.files.len(), 4);
}

#[test]
fn unsaved_edits_are_not_dropped_without_asking() {
    let mut rt = open("projects-editing");
    press(&mut rt, "file-close");
    assert!(matches!(
        rt.state.ui.projects.confirm,
        Some(Confirm::Discard(_))
    ));
    assert!(rt.state.ui.projects.open.is_some());
    press(&mut rt, "confirm-yes");
    assert!(rt.state.ui.projects.open.is_none());
}

#[test]
fn a_save_without_a_server_keeps_the_edits() {
    let mut rt = open("projects-editing");
    press(&mut rt, "file-save");
    let file = rt.state.ui.projects.open.as_ref().expect("still open");
    assert!(file.dirty());
    assert!(!file.saving);
    assert!(rt.state.ui.projects.error.is_some());
}

#[test]
fn the_server_version_can_replace_mine_after_a_conflict() {
    let mut rt = open("projects-conflict");
    press(&mut rt, "conflict-reload");
    let file = rt.state.ui.projects.open.as_ref().expect("open");
    assert_eq!(file.edit.text, "theirs\n");
    assert!(!file.dirty());
}

#[test]
fn an_empty_name_or_command_is_explained() {
    let mut rt = open("projects");
    press(&mut rt, "project-create");
    assert!(shows(&rt, "Enter a project name before creating a folder."));
    rt.state.ui.projects.check_cmd = TextEdit::new("");
    rt.frame(2.0);
    press(&mut rt, "check-save");
    assert!(shows(&rt, "Enter a check command"));
}

#[test]
fn ask_in_chat_fills_the_composer() {
    let mut rt = open("projects");
    press(&mut rt, "file-ask");
    assert_eq!(
        rt.state.session.composer,
        "Please review `projects/garden-tracker/src/main.rs`: "
    );
}

#[test]
fn lines_and_positions() {
    assert_eq!(line_start("a\nbb\nc", 1), 0);
    assert_eq!(line_start("a\nbb\nc", 3), 5);
    assert_eq!(line_start("a", 9), 1);
    assert_eq!(zero_based("3"), 2);
    assert_eq!(zero_based("x"), 0);
}
