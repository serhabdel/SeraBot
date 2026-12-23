use serabot_desktop::session::{Section, SettingsSection, Theme};

use super::SCENES;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn scene(name: &str) -> fn(&mut crate::app::App) {
    SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .expect("scene")
        .1
}

#[test]
fn the_page_draws() {
    renders(SCENES);
}

#[test]
fn freezing_asks_first() {
    let mut rt = runtime(scene("home"), (1280.0, 820.0), Theme::Dark);
    press(&mut rt, "Freeze automation");
    assert_eq!(rt.state.ui.home.confirm_freeze, Some(true));
    assert!(shows(&rt, "Freeze automation?"));
    press(&mut rt, "Cancel");
    assert_eq!(rt.state.ui.home.confirm_freeze, None);
    assert!(rt.state.ui.home.remote.lock().error.is_none());
}

#[test]
fn a_frozen_home_offers_to_resume() {
    let mut rt = runtime(scene("home-frozen"), (1280.0, 820.0), Theme::Dark);
    assert!(shows(&rt, "Automation is frozen"));
    assert!(!shows(&rt, "Freeze automation"));
    press(&mut rt, "Resume automation");
    assert_eq!(rt.state.ui.home.confirm_freeze, Some(false));
}

#[test]
fn rows_open_where_they_point() {
    let mut rt = runtime(scene("home"), (1280.0, 900.0), Theme::Light);
    press(&mut rt, "stat-tasks");
    assert_eq!(rt.state.session.section, Section::Tasks);

    let mut rt = runtime(scene("home"), (1280.0, 900.0), Theme::Light);
    press(&mut rt, "All approvals");
    assert_eq!(rt.state.session.section, Section::Settings);
    assert_eq!(rt.state.session.settings_section, SettingsSection::Safety);
}
