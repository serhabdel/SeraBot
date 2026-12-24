//! One card per provider the server offers: state, warnings, the gateway
//! strip, the member's accounts and the actions.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, ButtonVariant, Kit, Switch};
use serabot_desktop::provider_accounts::{self, SigninBlocker};
use serabot_desktop::theme::Tone;
use serabot_desktop::{ProviderStatus, branding, net_relay, provider_view, usage_insights};

use super::{Canary, accounts, inbox, signed_in_on_server};
use crate::app::pages::integrations::parts::{self, wipe};
use crate::app::pages::integrations::remote;
use crate::app::{App, widgets};

pub fn title(provider: &ProviderStatus) -> String {
    provider_view::card_title(provider, branding::brand_label(&provider.kind))
}

pub fn card(s: &App, k: &Kit, p: &ProviderStatus, layer: &mut Vec<El>) -> El {
    let session = &s.session;
    let can_write = session.can_admin();
    let admin = session.is_admin();
    let conn = provider_view::connection(p, signed_in_on_server(p));
    let preset = provider_view::preset_of(p);
    let name = title(p);
    let kind_label = provider_view::human_kind(&p.kind).to_owned();
    let line = if name != kind_label && !name.contains(&kind_label) {
        format!("{kind_label} · {}", provider_view::model_line(p))
    } else {
        provider_view::model_line(p)
    };
    let id = p.id.clone();

    let mut head = row().w_full().gap(8.0).items_center().child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(widgets::section_title(k, &name))
            .child(parts::note(k, &line)),
    );
    if p.is_default {
        head = head.child(Badge::new("Default").variant(BadgeVariant::Accent).build(k));
    }
    head = head.child(parts::chip(k, conn.tone(), conn.label()));
    let mut body = vec![head];

    if !p.models.is_empty() {
        let shown = p
            .models
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let extra = p.models.len().saturating_sub(4);
        let line = if extra > 0 {
            format!("Models: {shown} +{extra} more")
        } else {
            format!("Models: {shown}")
        };
        body.push(
            text(line)
                .font(k.ty.ui_compact)
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    if !p.data_egress_approved {
        body.push(parts::warning(
            k,
            "Data egress is not approved for this provider, so bots do not send it anything yet.",
        ));
    }
    if let Some(notice) = provider_accounts::kind_mismatch_notice(p) {
        body.push(parts::warning(k, notice));
    } else if let Some(blocker) = provider_accounts::signin_blocker(p, admin) {
        body.push(signin_notice(s, k, &id, blocker));
    }
    if p.pending_restart {
        if admin {
            body.push(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .role("status")
                    .child(el().grow(1.0).min_w(0.0).child(parts::body(
                        k,
                        "Saved. Restart the server so your bots can use it.",
                    )))
                    .child(parts::styled(
                        k,
                        &format!("restart-{id}"),
                        "Restart server",
                        ButtonVariant::Neutral,
                        !can_write,
                        |a, _| a.session.request_restart(),
                    )),
            );
        } else {
            body.push(parts::note(
                k,
                "Your bots can use it once the admin restarts the server.",
            ));
        }
    }
    if let Some(test) = session.state.provider_tests.get(&p.id) {
        let (tone, message) = provider_view::format_provider_test(test);
        body.push(parts::chip(k, tone, &message));
    }
    if let Some(canary) = s.ui.providers.canary.get(&p.id) {
        body.extend(canary_report(k, canary));
    }
    if p.kind == "claude-agent-sdk" {
        body.push(accounts::gateway(s, k, &id));
    }
    body.push(accounts::block(s, k, p, layer));
    if let Some(relay) = relay_row(s, k, p) {
        body.push(relay);
    }

    let mut foot = Vec::new();
    let star = p
        .default_model
        .clone()
        .or_else(|| p.models.first().cloned());
    if !p.is_default
        && conn.is_connected()
        && let Some(model) = star
    {
        let id = id.clone();
        foot.push(parts::styled(
            k,
            &format!("default-{id}"),
            "Make default",
            ButtonVariant::Neutral,
            !can_write,
            move |a, _| a.session.set_default_provider(id.clone(), model.clone()),
        ));
    }
    if p.accounts.is_empty() && conn.is_connected() {
        let testing = session.provider_testing.as_deref() == Some(p.id.as_str());
        let id = id.clone();
        foot.push(parts::styled(
            k,
            &format!("test-{id}"),
            if testing { "Testing" } else { "Test" },
            ButtonVariant::Neutral,
            !can_write || testing,
            move |a, _| a.session.test_provider(id.clone()),
        ));
    }
    let running = matches!(s.ui.providers.canary.get(&p.id), Some(Canary::Running));
    let canary_id = id.clone();
    foot.push(parts::styled(
        k,
        &format!("canary-{id}"),
        if running {
            "Testing route"
        } else {
            "Test route"
        },
        ButtonVariant::Ghost,
        running,
        move |a, tx| run_canary(a, tx, canary_id.clone()),
    ));
    if let Some(url) = preset.map(|p| p.key_url).filter(|url| !url.is_empty()) {
        foot.push(parts::ghost(
            k,
            &format!("key-url-{id}"),
            "Get a key",
            move |a, _| a.session.open_in_browser(url.to_owned()),
        ));
    }
    if p.managed && admin {
        let id = id.clone();
        foot.push(parts::ghost(
            k,
            &format!("remove-provider-{id}"),
            "Remove provider",
            move |a, _| a.ui.providers.confirm_remove = Some(id.clone()),
        ));
    }
    body.push(parts::actions(foot));

    el().key(format!("provider-{}", p.id))
        .w_full()
        .label(name)
        .child(widgets::panel(k, body))
}

fn canary_report(k: &Kit, canary: &Canary) -> Vec<El> {
    match canary {
        Canary::Running => vec![parts::note(k, "Running the route checks.").role("status")],
        Canary::Done(Err(message)) => vec![parts::error(
            k,
            &format!("Route canary could not run: {message}"),
        )],
        Canary::Done(Ok(report)) => {
            let (tone, word) = if report.passed {
                (Tone::Ok, "Route canary passed")
            } else {
                (Tone::Danger, "Route canary found problems")
            };
            let mut lines = vec![
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(parts::chip(k, tone, word))
                    .child(parts::note(
                        k,
                        &format!("{}/{}", report.provider, report.model),
                    )),
            ];
            lines.extend(report.checks.iter().map(|check| {
                let result = if check.skipped {
                    "skipped"
                } else if check.passed {
                    "passed"
                } else {
                    "failed"
                };
                parts::note(k, &format!("{}: {result}. {}", check.name, check.detail))
            }));
            lines
        }
    }
}

fn run_canary(app: &mut App, tx: &mut Tx, id: String) {
    app.ui.providers.canary.insert(id.clone(), Canary::Running);
    let target = id.clone();
    remote::run(
        app,
        tx,
        inbox,
        move |credentials| {
            usage_insights::run_provider_canary(&credentials, &target, None)
                .map_err(|error| error.to_string())
        },
        move |a, _, result| {
            a.ui.providers.canary.insert(id, Canary::Done(result));
        },
    );
}

fn signin_notice(s: &App, k: &Kit, id: &str, blocker: SigninBlocker) -> El {
    let can_write = s.session.can_admin();
    let mut body = vec![parts::warning(k, blocker.message())];
    match (blocker, blocker.fix_label()) {
        (SigninBlocker::ClientSecret { can_fix: true }, Some(label)) => {
            let target = id.to_owned();
            let save = move |a: &mut App| {
                let value = a.ui.providers.client_secret.text.trim().to_owned();
                if value.is_empty() || !a.session.can_admin() {
                    return;
                }
                wipe(&mut a.ui.providers.client_secret);
                a.session.resave_provider(&target, Some(value));
            };
            let again = save.clone();
            body.push(parts::secret(
                k,
                &format!("client-secret-{id}"),
                "Google client secret",
                &s.ui.providers.client_secret,
                "Google client secret",
                false,
                |a| &mut a.ui.providers.client_secret,
                |_| {},
                move |a, _| again(a),
            ));
            body.push(parts::styled(
                k,
                &format!("save-secret-{id}"),
                label,
                ButtonVariant::Neutral,
                !can_write || s.ui.providers.client_secret.text.trim().is_empty(),
                move |a, _| save(a),
            ));
            body.push(parts::note(
                k,
                "Stored encrypted on the server and never shown again. It is the public secret of Google's Antigravity desktop client.",
            ));
        }
        (_, Some(label)) => {
            let target = id.to_owned();
            body.push(parts::styled(
                k,
                &format!("fix-{id}"),
                label,
                ButtonVariant::Neutral,
                !can_write,
                move |a, _| a.session.resave_provider(&target, None),
            ));
        }
        _ => {}
    }
    col().w_full().gap(8.0).children(body)
}

pub fn load_relay(app: &mut App, tx: &mut Tx) {
    remote::run(
        app,
        tx,
        inbox,
        |credentials| net_relay::get_settings(&credentials),
        |a, _, result| match result {
            Ok(value) => {
                a.ui.providers.relay = Some(value);
                a.ui.providers.relay_error = None;
            }
            Err(message) => a.ui.providers.relay_error = Some(message),
        },
    );
}

/// `(enabled, selected kinds)` after flipping `kind` to `on`. With the relay
/// off, only the provider asked for is chosen, never an earlier selection.
pub fn relay_change(
    enabled: bool,
    selected: &[String],
    kind: &str,
    on: bool,
) -> (bool, Vec<String>) {
    let mut chosen: Vec<String> = if enabled || !on {
        selected.iter().filter(|k| *k != kind).cloned().collect()
    } else {
        Vec::new()
    };
    if on {
        chosen.push(kind.to_owned());
    }
    (enabled || on, chosen)
}

fn relay_row(s: &App, k: &Kit, p: &ProviderStatus) -> Option<El> {
    let ui = &s.ui.providers;
    let view = ui.relay.as_ref()?;
    let listed = view["providers"].as_array()?;
    let entry = listed.iter().find(|e| e["kind"] == p.kind.as_str())?;
    let enabled = view["enabled"].as_bool().unwrap_or(false);
    let on = enabled && entry["selected"].as_bool().unwrap_or(false);
    let selected: Vec<String> = listed
        .iter()
        .filter(|e| e["selected"].as_bool().unwrap_or(false))
        .filter_map(|e| e["kind"].as_str().map(str::to_owned))
        .collect();
    let kind = p.kind.clone();
    let mut body = col().w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .min_h(36.0)
            .child(
                Switch::new(on)
                    .key(format!("relay-{}", p.id))
                    .label("Route through this PC")
                    .hide_label()
                    .on_toggle_tx(move |a: &mut App, tx: &mut Tx| {
                        if a.ui.providers.relay_busy {
                            return;
                        }
                        let (enabled, chosen) = relay_change(enabled, &selected, &kind, !on);
                        a.ui.providers.relay_busy = true;
                        remote::run(
                            a,
                            tx,
                            inbox,
                            move |credentials| {
                                net_relay::put_settings(&credentials, enabled, &chosen)
                            },
                            |a, _, result| {
                                a.ui.providers.relay_busy = false;
                                match result {
                                    Ok(value) => {
                                        a.ui.providers.relay = Some(value);
                                        a.ui.providers.relay_error = None;
                                    }
                                    Err(message) => a.ui.providers.relay_error = Some(message),
                                }
                            },
                        );
                    })
                    .build(k),
            )
            .child(parts::body(k, "Route through this PC"))
            .child(el().grow(1.0).min_w(0.0).child(parts::note(
                k,
                "Only the listed provider hosts can be reached, never your home network. When this PC is off, those providers fail over to the next route.",
            ))),
    );
    if let Some(message) = &ui.relay_error {
        body = body.child(parts::error(k, message));
    }
    Some(body)
}
