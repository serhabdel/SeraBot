use serabot_desktop::session::Theme;

use super::{SCENES, TaskStatusFilter, TaskView};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> rune::Runtime<App> {
    let scene = SCENES.iter().find(|(n, _)| *n == name).expect("scene").1;
    runtime(scene, (1280.0, 900.0), Theme::Dark)
}

#[test]
fn the_page_draws() {
    renders(SCENES);
}

#[test]
fn delete_needs_a_second_press() {
    let mut rt = open("tasks");
    press(&mut rt, "delete-t2");
    assert_eq!(rt.state.ui.tasks.confirm_delete.as_deref(), Some("t2"));
    press(&mut rt, "keep-t2");
    assert_eq!(rt.state.ui.tasks.confirm_delete, None);
    press(&mut rt, "delete-t2");
    press(&mut rt, "confirm-t2");
    assert_eq!(rt.state.ui.tasks.confirm_delete, None);
}

#[test]
fn the_editor_checks_what_is_typed() {
    let mut rt = open("tasks");
    press(&mut rt, "edit-t2");
    let draft = rt.state.ui.tasks.editing.as_ref().expect("open editor");
    assert_eq!(draft.title.text, "Review the supplier contract");
    assert_eq!(draft.status, "doing");
    rt.state.ui.tasks.editing.as_mut().expect("draft").due =
        rune::TextEdit::new("2026-02-30");
    press(&mut rt, "Save changes");
    assert!(shows(&rt, "Use YYYY-MM-DD"));
    press(&mut rt, "Cancel");
    assert!(rt.state.ui.tasks.editing.is_none());
}

#[test]
fn the_composer_refuses_a_bad_date_and_clears_on_a_good_one() {
    let mut rt = open("tasks");
    press(&mut rt, "New task");
    assert!(rt.state.ui.tasks.composer_open);
    rt.state.ui.tasks.title = rune::TextEdit::new("Call the bank");
    rt.state.ui.tasks.due = rune::TextEdit::new("soon");
    rt.frame(2.0);
    press(&mut rt, "Add task");
    assert!(rt.state.ui.tasks.due_error.is_some());
    press(&mut rt, "chip-1");
    press(&mut rt, "Add task");
    assert!(rt.state.ui.tasks.title.text.is_empty());
    assert!(rt.state.ui.tasks.due.text.is_empty());
}

#[test]
fn views_and_filters_change() {
    let mut rt = open("tasks");
    press(&mut rt, "Board");
    assert_eq!(rt.state.ui.tasks.view, TaskView::Kanban);
    assert!(shows(&rt, "In progress") || shows(&rt, "Doing"));
    press(&mut rt, "Calendar");
    assert_eq!(rt.state.ui.tasks.view, TaskView::Calendar);
    press(&mut rt, "Next month");
    assert_eq!(rt.state.ui.tasks.month_offset, 1);
    press(&mut rt, "This month");
    press(&mut rt, "Add task on this day");
    assert_eq!(rt.state.ui.tasks.view, TaskView::Todo);
    assert_eq!(rt.state.ui.tasks.due.text, super::model::today_iso());
    press(&mut rt, "Done");
    assert_eq!(rt.state.ui.tasks.status_filter, TaskStatusFilter::Done);
    press(&mut rt, "Reset filters");
    assert_eq!(rt.state.ui.tasks.status_filter, TaskStatusFilter::All);
}
