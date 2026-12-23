use super::*;
use crate::app::Scene;
use crate::app::shell::test_support::{press, renders, runtime, shows};
use serabot_desktop::session::Theme;

fn scene(name: &str) -> fn(&mut App) {
    SCENES
        .iter()
        .find(|(n, _): &&Scene| *n == name)
        .expect("scene")
        .1
}

#[test]
fn scenes_draw() {
    renders(SCENES);
}

#[test]
fn delete_asks_before_it_acts() {
    let mut rt = runtime(scene("vault"), (1280.0, 2000.0), Theme::Dark);
    press(&mut rt, "delete-venue-portal");
    let vault = &rt.state.session.panel.vault;
    assert_eq!(vault.confirm_delete.as_deref(), Some("venue-portal"));
    assert_eq!(vault.deleting, None);
    press(&mut rt, "keep-venue-portal");
    assert_eq!(rt.state.session.panel.vault.confirm_delete, None);
    press(&mut rt, "delete-venue-portal");
    press(&mut rt, "confirm-venue-portal");
    assert_eq!(
        rt.state.session.panel.vault.deleting.as_deref(),
        Some("venue-portal")
    );
}

#[test]
fn filters_narrow_the_list() {
    let mut rt = runtime(scene("vault"), (1280.0, 2000.0), Theme::Light);
    press(&mut rt, "API key (1)");
    assert_eq!(rt.state.ui.vault.kind, Some(VaultKind::ApiKey));
    assert!(shows(&rt, "1 of 3"));
    let entries = &rt.state.session.panel.vault.entries;
    assert_eq!(filtered(entries, "books.example", None).len(), 1);
    assert_eq!(filtered(entries, "nothing", None).len(), 0);
    assert_eq!(stats(entries), (3, 2, 1, 3));
}

#[test]
fn adding_opens_a_blank_form_and_cancel_closes_it() {
    let mut rt = runtime(scene("vault"), (1280.0, 820.0), Theme::Dark);
    press(&mut rt, "Add credential");
    assert!(rt.state.session.panel.vault.form.is_some());
    press(&mut rt, "Cancel");
    assert!(rt.state.session.panel.vault.form.is_none());
}

#[test]
fn the_import_picker_toggles_and_closes() {
    let mut rt = runtime(scene("vault-import"), (1280.0, 820.0), Theme::Dark);
    assert!(shows(&rt, "Import 1"));
    press(&mut rt, "Select all");
    assert!(shows(&rt, "Import 2"));
    press(&mut rt, "Cancel");
    assert!(rt.state.session.panel.vault.import.is_none());
}
