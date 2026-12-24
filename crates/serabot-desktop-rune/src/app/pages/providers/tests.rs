use rune::{Runtime, TextEdit};
use serabot_desktop::session::Theme;

use super::{SCENES, cards};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> Runtime<App> {
    let (_, scene) = SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .expect("a scene of that name");
    runtime(*scene, (1280.0, 2400.0), Theme::Dark)
}

#[test]
fn every_scene_draws() {
    renders(SCENES);
}

#[test]
fn removing_a_provider_asks_first() {
    let mut rt = open("providers");
    press(&mut rt, "remove-provider-work");
    assert_eq!(
        rt.state.ui.providers.confirm_remove.as_deref(),
        Some("work")
    );
    press(&mut rt, "confirm-cancel");
    assert_eq!(rt.state.ui.providers.confirm_remove, None);
}

#[test]
fn removing_an_account_asks_first() {
    let mut rt = open("providers");
    press(&mut rt, "account-remove-work/a1");
    assert_eq!(
        rt.state.session.accounts_ui.confirm_remove,
        Some(("work".into(), "a1".into()))
    );
    assert!(shows(&rt, "Remove Team?"));
}

#[test]
fn adding_an_account_opens_the_sheet_and_masks_the_key() {
    let mut rt = open("providers");
    press(&mut rt, "account-add-work");
    assert_eq!(
        rt.state.session.accounts_ui.sheet_provider.as_deref(),
        Some("work")
    );
    rt.state.ui.providers.key = TextEdit::new("sk_synthetic_value");
    rt.frame(2.0);
    rt.frame(3.0);
    assert!(!shows(&rt, "sk_synthetic_value"));
    press(&mut rt, "account-close");
    assert!(rt.state.ui.providers.key.text.is_empty());
    assert_eq!(rt.state.session.accounts_ui.sheet_provider, None);
}

#[test]
fn the_add_provider_sheet_reports_what_is_missing() {
    let mut rt = open("providers-add");
    press(&mut rt, "provider-save");
    let draft = rt.state.ui.providers.add.as_ref().expect("still open");
    assert!(draft.submitted);
    press(&mut rt, "provider-cancel");
    assert!(rt.state.ui.providers.add.is_none());
}

#[test]
fn custom_provider_opens_the_sheet() {
    let mut rt = open("providers");
    press(&mut rt, "add-custom");
    assert!(rt.state.ui.providers.add.is_some());
}

#[test]
fn a_fallback_can_be_added_and_reset() {
    let mut rt = open("providers");
    rt.state.session.route_editor.hydrated = true;
    rt.state.session.route_editor.bot = Some("analyst".into());
    rt.frame(2.0);
    rt.frame(3.0);
    press(&mut rt, "add-fallback");
    assert!(!rt.state.session.route_editor.draft.fallbacks[0].is_empty());
    press(&mut rt, "route-reset");
    assert!(rt.state.session.route_editor.draft.fallbacks[0].is_empty());
}

#[test]
fn turning_the_relay_on_from_a_card_chooses_only_that_provider() {
    let earlier = vec!["google-antigravity".to_owned()];
    assert_eq!(
        cards::relay_change(false, &earlier, "anthropic", true),
        (true, vec!["anthropic".to_owned()])
    );
    assert_eq!(
        cards::relay_change(true, &earlier, "anthropic", true),
        (
            true,
            vec!["google-antigravity".to_owned(), "anthropic".to_owned()]
        )
    );
    assert_eq!(
        cards::relay_change(true, &earlier, "google-antigravity", false),
        (true, Vec::new())
    );
}
