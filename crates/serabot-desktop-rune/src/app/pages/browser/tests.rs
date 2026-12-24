use rune::{Key, KeyEvent, Mods};
use serabot_desktop::session::Theme;
use serabot_desktop::{BrowserInput, Modifier, SigninBlocked};

use super::focus::{BannerAction, banner_action};
use super::live::{KeyAction, key_action, map_point, text_chunks};
use super::*;
use crate::app::Scene;
use crate::app::shell::test_support::{press, renders, runtime, shows};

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
fn deleting_a_profile_asks_first() {
    let mut rt = runtime(scene("browser"), (1280.0, 2000.0), Theme::Dark);
    press(&mut rt, "delete-work");
    assert_eq!(rt.state.ui.browser.delete_profile.as_deref(), Some("work"));
    assert!(shows(&rt, "Its logins go too."));
    press(&mut rt, "keep-work");
    assert_eq!(rt.state.ui.browser.delete_profile, None);
}

#[test]
fn ending_a_browser_asks_first() {
    let mut rt = runtime(scene("browser-focus"), (1280.0, 900.0), Theme::Light);
    press(&mut rt, "end");
    assert!(rt.state.ui.browser.confirm_end);
    press(&mut rt, "Keep it");
    assert!(!rt.state.ui.browser.confirm_end);
    press(&mut rt, "All browsers");
    assert_eq!(rt.state.session.panel.focus, None);
}

#[test]
fn the_banner_leads_to_the_right_place() {
    let block = |provider: &str, kind: Option<&str>| SigninBlocked {
        provider: provider.into(),
        message: String::new(),
        kind: kind.map(str::to_owned),
    };
    assert_eq!(
        banner_action(&block("google", None)),
        BannerAction::ConnectGoogle
    );
    assert_eq!(
        banner_action(&block("portal", Some("needs_you"))),
        BannerAction::TakeControl
    );
    assert_eq!(
        banner_action(&block("portal", None)),
        BannerAction::Integrations
    );
}

#[test]
fn a_point_maps_to_page_pixels() {
    // A 320x200 picture letterboxed in a 640x600 area: drawn 640x400 at y 100.
    let map = |x, y, drag| {
        map_point(
            (x, y),
            (640.0, 600.0),
            (320.0, 200.0),
            (1280.0, 800.0),
            drag,
        )
    };
    assert_eq!(map(320.0, 300.0, false), Some((640.0, 400.0)));
    assert_eq!(map(0.0, 100.0, false), Some((0.0, 0.0)));
    assert_eq!(map(320.0, 50.0, false), None);
    assert_eq!(map(700.0, 50.0, true), Some((1280.0, 0.0)));
}

#[test]
fn keys_follow_the_live_input_rules() {
    let event = |key, mods| KeyEvent { key, mods };
    let ctrl = Mods {
        ctrl: true,
        ..Default::default()
    };
    let send = |input| Some(KeyAction::Send(input));
    assert_eq!(
        key_action(&event(Key::Text("é".into()), Mods::default())),
        send(BrowserInput::Text { text: "é".into() })
    );
    assert_eq!(
        key_action(&event(Key::Command('v'), ctrl)),
        Some(KeyAction::Paste)
    );
    assert_eq!(
        key_action(&event(Key::Command('c'), ctrl)),
        Some(KeyAction::Copy { then: None })
    );
    assert_eq!(
        key_action(&event(Key::Command('a'), ctrl)),
        send(BrowserInput::Key {
            key: "a".into(),
            modifiers: vec![Modifier::Ctrl],
        })
    );
    assert_eq!(
        key_action(&event(Key::Up, Mods::default())),
        send(BrowserInput::Key {
            key: "ArrowUp".into(),
            modifiers: Vec::new(),
        })
    );
    let chunks = text_chunks(&"a".repeat(25_000));
    assert_eq!(chunks.len(), 10);
    assert!(chunks.iter().all(|c| c.len() == 2000));
}
