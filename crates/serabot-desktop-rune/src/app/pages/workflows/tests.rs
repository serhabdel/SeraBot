use serabot_desktop::session::{Section, Theme};

use super::remote::NOT_SIGNED_IN;
use super::{Confirm, SCENES, Selected, Tab};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> rune::Runtime<App> {
    let scene = SCENES.iter().find(|(n, _)| *n == name).expect("scene").1;
    runtime(scene, (1280.0, 2400.0), Theme::Dark)
}

#[test]
fn the_page_draws() {
    renders(SCENES);
}

#[test]
fn delete_needs_a_second_press() {
    let mut rt = open("workflows");
    press(&mut rt, "delete-morning_brief");
    assert_eq!(
        rt.state.ui.workflows.confirm,
        Some(Confirm::Routine("morning_brief".into()))
    );
    press(&mut rt, "keep-morning_brief");
    assert_eq!(rt.state.ui.workflows.confirm, None);
    press(&mut rt, "delete-tenders");
    press(&mut rt, "confirm-tenders");
    assert_eq!(rt.state.ui.workflows.confirm, None);
}

#[test]
fn freezing_asks_and_reports_when_signed_out() {
    let mut rt = open("workflows");
    press(&mut rt, "freeze-all");
    assert_eq!(rt.state.ui.workflows.confirm_freeze, Some(true));
    press(&mut rt, "freeze-confirm");
    assert_eq!(rt.state.ui.workflows.confirm_freeze, None);
    assert!(shows(&rt, "Could not freeze automation"));
    assert!(shows(&rt, NOT_SIGNED_IN));
}

#[test]
fn a_step_is_checked_off_and_a_flow_is_shown() {
    let mut rt = open("workflows");
    press(&mut rt, "step-conv-plan-0001-1");
    let draft = &rt.state.ui.workflows.plan_drafts["conv-plan-0001"];
    assert!(draft.steps[1].1);
    press(&mut rt, "flow-tenders");
    assert_eq!(
        rt.state.ui.workflows.selected,
        Some(Selected::Source("tenders".into()))
    );
    press(&mut rt, "chat-conv-plan-0001");
    assert_eq!(rt.state.session.section, Section::Chat);
}

#[test]
fn the_editor_refuses_a_bad_time() {
    let mut rt = open("workflows-edit");
    rt.state
        .ui
        .workflows
        .routine_draft
        .as_mut()
        .expect("editor")
        .time = rune::TextEdit::new("25:00");
    rt.frame(2.0);
    press(&mut rt, "Save changes");
    assert!(shows(&rt, "Enter a valid 24-hour time"));
    press(&mut rt, "edit-morning_brief");
    assert!(rt.state.ui.workflows.routine_draft.is_none());
}

#[test]
fn the_create_dialog_checks_a_feed_before_adding_it() {
    let mut rt = open("workflows-create");
    press(&mut rt, "RSS feed source");
    press(&mut rt, "create-submit");
    assert!(shows(&rt, "Enter a feed name."));
    let form = rt.state.ui.workflows.create.as_mut().expect("form");
    form.feed_name = rune::TextEdit::new("releases");
    form.feed_url = rune::TextEdit::new("https://example.invalid/releases.xml");
    rt.frame(2.0);
    press(&mut rt, "create-submit");
    assert!(rt.state.ui.workflows.create.is_none());
}

#[test]
fn pipelines_confirm_before_deleting() {
    let mut rt = open("workflows-pipelines");
    assert_eq!(rt.state.ui.workflows.tab, Tab::Pipelines);
    assert!(shows(&rt, "Re-run from step 2"));
    press(&mut rt, "delete-p1");
    assert_eq!(
        rt.state.ui.workflows.confirm,
        Some(Confirm::Pipeline("p1".into()))
    );
    press(&mut rt, "keep-p1");
    press(&mut rt, "run-p1");
    assert!(shows(&rt, NOT_SIGNED_IN));
}
