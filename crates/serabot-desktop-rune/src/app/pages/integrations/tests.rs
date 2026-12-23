use rune::{Runtime, TextEdit};
use serabot_desktop::integrations::Tab;
use serabot_desktop::session::Theme;

use super::{Confirm, SCENES};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> Runtime<App> {
    let (_, scene) = SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .expect("a scene of that name");
    runtime(*scene, (1280.0, 1400.0), Theme::Dark)
}

#[test]
fn every_scene_draws() {
    renders(SCENES);
}

#[test]
fn tabs_switch_and_rows_open_their_sheet() {
    let mut rt = open("integrations");
    press(&mut rt, "connector-notion");
    assert_eq!(rt.state.session.integration_open.as_deref(), Some("notion"));
    rt.state.session.close_connector_sheet();
    rt.frame(2.0);
    rt.frame(3.0);
    press(&mut rt, "Marketplace");
    assert_eq!(rt.state.ui.integrations.tab, Tab::Marketplace);
}

#[test]
fn disconnecting_asks_first() {
    let mut rt = open("integrations");
    rt.state.session.integration_open = Some("notion".into());
    rt.frame(2.0);
    rt.frame(3.0);
    press(&mut rt, "disconnect");
    assert_eq!(
        rt.state.ui.integrations.confirm,
        Some(Confirm::Disconnect("notion".into()))
    );
    press(&mut rt, "confirm-cancel");
    assert_eq!(rt.state.ui.integrations.confirm, None);
}

#[test]
fn removing_a_bot_asks_first() {
    let mut rt = open("integrations-bots");
    press(&mut rt, "remove-analyst");
    assert_eq!(
        rt.state.ui.integrations.confirm,
        Some(Confirm::RemoveBot("analyst".into()))
    );
    assert!(shows(&rt, "Remove "));
}

#[test]
fn a_typed_composio_key_is_cleared_and_never_drawn() {
    let mut rt = open("integrations-composio");
    rt.state.session.state.connectors.iter_mut().for_each(|c| {
        if c.id == "composio" {
            c.connected = Some(false);
        }
    });
    rt.state.ui.integrations.composio_key = TextEdit::new("ak_synthetic_value");
    rt.frame(2.0);
    rt.frame(3.0);
    assert!(!shows(&rt, "ak_synthetic_value"));
    press(&mut rt, "composio-connect");
    assert!(rt.state.ui.integrations.composio_key.text.is_empty());
}

#[test]
fn the_mail_form_reports_what_is_missing() {
    let mut rt = open("integrations-mail");
    press(&mut rt, "mail-add");
    assert!(rt.state.ui.integrations.mail.form.is_some());
    rt.frame(2.0);
    press(&mut rt, "mail-submit");
    assert!(rt.state.ui.integrations.mail.error.is_some());
}

#[test]
fn a_custom_server_form_opens_and_cancels() {
    let mut rt = open("integrations-market");
    press(&mut rt, "mcp-add");
    assert!(rt.state.ui.integrations.mcp.form.is_some());
    rt.frame(2.0);
    press(&mut rt, "mcp-cancel");
    assert!(rt.state.ui.integrations.mcp.form.is_none());
}

#[test]
fn a_placeholder_plugin_offers_no_install() {
    let mut rt = open("integrations-plugin");
    let detail = rt.state.session.state.marketplace_detail.as_mut().unwrap();
    detail.plugin.installed = false;
    detail.plugin.enabled = false;
    detail.plugin.accounts.clear();
    detail.plugin.permissions.egress = vec!["mcp.example.invalid".into()];
    rt.frame(2.0);
    rt.frame(3.0);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("plugin-Install"))
    );
}

#[test]
fn whatsapp_sign_out_asks_first() {
    let mut rt = open("integrations-whatsapp");
    press(&mut rt, "wa-sign-out");
    assert_eq!(rt.state.ui.integrations.confirm, Some(Confirm::WhatsApp));
}
