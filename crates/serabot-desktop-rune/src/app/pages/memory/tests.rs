use super::*;
use crate::app::shell::test_support::{press, renders, runtime, shows};
use serabot_desktop::session::Theme;

fn scene(name: &str) -> fn(&mut App) {
    SCENES.iter().find(|(n, _)| *n == name).expect("scene").1
}

#[test]
fn scenes_draw() {
    renders(SCENES);
}

#[test]
fn editing_and_forgetting_ask_first() {
    let mut rt = runtime(scene("memory"), (1280.0, 2000.0), Theme::Dark);
    press(&mut rt, "delete-m1");
    assert_eq!(
        rt.state.session.memory.delete_confirm.as_deref(),
        Some("m1")
    );
    press(&mut rt, "keep-m1");
    assert_eq!(rt.state.session.memory.delete_confirm, None);
    press(&mut rt, "edit-m1");
    assert_eq!(rt.state.session.memory.editing.as_deref(), Some("m1"));
    assert_eq!(
        rt.state.ui.memory.edit.text,
        "Invoices go out on the first working day."
    );
    press(&mut rt, "cancel-m1");
    assert_eq!(rt.state.session.memory.editing, None);
}

#[test]
fn the_review_queue_confirms_a_delete() {
    let mut rt = runtime(scene("memory"), (1280.0, 2000.0), Theme::Light);
    assert!(shows(&rt, "1 conflict"));
    press(&mut rt, "review-delete-r1");
    assert!(shows(&rt, "Delete this memory?"));
    press(&mut rt, "review-no-r1");
    assert_eq!(rt.state.ui.memory.review.confirm, None);
    press(&mut rt, "Collapse");
    assert!(rt.state.ui.memory.review.collapsed);
}

#[test]
fn status_filters_reach_the_session() {
    let mut rt = runtime(scene("memory"), (1280.0, 2000.0), Theme::Dark);
    press(&mut rt, "Learned");
    assert_eq!(rt.state.session.memory.filter, "learned");
    press(&mut rt, "memory-add");
    assert!(rt.state.ui.memory.composing);
}

#[test]
fn facets_and_drafts_follow_the_rules() {
    let today = model::today();
    let facets = model::Facets {
        bot: model::GENERAL.into(),
        ..Default::default()
    };
    let shown: Vec<_> = model::sample()
        .into_iter()
        .filter(|m| facets.matches(m, today))
        .collect();
    assert_eq!(shown.len(), 1);
    assert!(model::validate("   ").is_err());
    assert!(model::validate(&"a".repeat(model::MAX_MEMORY_CHARS + 1)).is_err());
}
