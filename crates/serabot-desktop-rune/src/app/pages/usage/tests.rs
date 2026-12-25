//! Tests for the usage page. All data is synthetic; no request ever fires
//! (scenes seed the remotes, and no scene sets credentials).

use rune::{Runtime, TextEdit};
use serabot_desktop::session::Theme;

use super::SCENES;
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn scene(name: &str) -> Runtime<App> {
    let (_, set) = SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no scene {name}"));
    runtime(*set, (1280.0, 1400.0), Theme::Dark)
}

#[test]
fn every_scene_draws() {
    renders(SCENES);
}

#[test]
fn the_leaderboard_shows_cost_and_cache_hit() {
    let rt = scene("usage");
    assert!(shows(&rt, "Cost & cache-hit leaderboard"));
    assert!(shows(&rt, "$12.34"));
    assert!(shows(&rt, "62%"));
    assert!(shows(&rt, "weekly-digest"));
    assert!(shows(&rt, "Per routine"));
}

#[test]
fn the_channels_card_shares_out_the_turns() {
    let rt = scene("usage");
    assert!(shows(&rt, "Where you talk to your bots"));
    assert!(shows(&rt, "120 turns · 80%"));
    assert!(shows(&rt, "150 turns over 30 days."));
}

#[test]
fn the_budget_form_follows_the_saved_policy() {
    let rt = scene("usage");
    assert!(shows(&rt, "Near budget (80%)"));
    assert!(shows(&rt, "$21.00 of $25.00 this month · 84%"));
    // The seeded policy is alert_only with a $25.00 budget: the mount-time
    // sync copied it into the form.
    assert_eq!(rt.state.ui.usage.mode, 0);
    assert_eq!(rt.state.ui.usage.budget_dollars.text, "25.00");
}

#[test]
fn the_downgrade_form_shows_the_saved_fallback_route() {
    let rt = scene("usage-budget-downgrade");
    assert!(shows(&rt, "Fallback route provider"));
    assert_eq!(rt.state.ui.usage.mode, 1);
    assert_eq!(rt.state.ui.usage.fb_provider.text, "openai");
    assert_eq!(rt.state.ui.usage.fb_model.text, "example-mini");
}

#[test]
fn save_rejects_a_budget_that_is_not_a_number() {
    let mut rt = scene("usage");
    rt.state.ui.usage.budget_dollars = TextEdit::new("abc");
    press(&mut rt, "usage-budget-save");
    assert!(shows(&rt, "Enter a monthly budget in dollars"));
}

#[test]
fn downgrade_mode_asks_for_a_fallback_route() {
    let mut rt = scene("usage-budget-downgrade");
    rt.state.ui.usage.fb_provider = TextEdit::default();
    rt.state.ui.usage.fb_model = TextEdit::default();
    press(&mut rt, "usage-budget-save");
    assert!(shows(&rt, "needs a fallback provider and model"));
}

#[test]
fn the_period_switch_changes_the_window() {
    let mut rt = scene("usage");
    rt.state.ui.usage.days = 7;
    rt.invalidate();
    rt.frame(0.0);
    rt.frame(1.0);
    assert!(shows(&rt, "last 7 days"));
}
