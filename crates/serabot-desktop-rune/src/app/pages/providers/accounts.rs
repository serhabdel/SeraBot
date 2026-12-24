//! A card's accounts, the Claude Agent gateway strip and the removal questions.

use rune::{El, col, el, row, text};
use rune_kit::{ButtonVariant, Kit, Progress, Switch};
use serabot_desktop::provider_accounts::{self as accounts, AccountState, AddMethod, QuotaView};
use serabot_desktop::provider_view;
use serabot_desktop::theme::Tone;
use serabot_desktop::{ProviderAccount, ProviderStatus};

use super::{inbox, sheet};
use crate::app::pages::integrations::parts;
use crate::app::pages::integrations::remote;
use crate::app::{App, icons};

const QUOTA_KINDS: [&str; 7] = [
    "muse-code",
    "google-antigravity",
    "opencode-go",
    "claude-agent-sdk",
    "kiro",
    "github-copilot",
    "openai-codex",
];

pub fn block(s: &App, k: &Kit, p: &ProviderStatus, _layer: &mut [El]) -> El {
    let preset = provider_view::preset_of(p);
    let methods = accounts::add_methods(p, preset);
    let ordered: Vec<&ProviderAccount> = accounts::ordered(&p.accounts);
    if methods.is_empty() && ordered.is_empty() {
        return col();
    }
    let can_write = s.session.can_admin();
    let signs_in = accounts::first_sign_in_method(&methods).is_some();
    let takes_key = methods.contains(&AddMethod::Key);
    let add_label = accounts::add_button_label(&methods, !ordered.is_empty());
    let add_off = !(can_write && accounts::can_add(p) && !methods.is_empty());

    let summary = if ordered.is_empty() {
        "Accounts".to_owned()
    } else {
        accounts::summary_line(&p.accounts)
    };
    let mut head = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(el().grow(1.0).min_w(0.0).child(parts::body(k, &summary)));
    if !methods.is_empty() {
        if signs_in && takes_key {
            let id = p.id.clone();
            head = head.child(parts::styled(
                k,
                &format!("use-key-{id}"),
                "Use a key",
                ButtonVariant::Ghost,
                add_off,
                move |a, _| {
                    a.ui.providers.wipe_sheet();
                    a.session.open_add_account(&id);
                    a.session.set_add_method(AddMethod::Key);
                },
            ));
        }
        let id = p.id.clone();
        head = head.child(parts::styled(
            k,
            &format!("account-add-{id}"),
            add_label,
            ButtonVariant::Neutral,
            add_off,
            move |a, _| {
                a.ui.providers.wipe_sheet();
                if signs_in {
                    a.session.sign_in_now(&id);
                } else {
                    a.session.open_add_account(&id);
                }
            },
        ));
    }
    let mut body = vec![head];
    if !accounts::can_add(p) {
        body.push(parts::note(
            k,
            "This provider holds the most accounts it can.",
        ));
    }
    if ordered.is_empty() {
        let message = if p.credential.configured {
            if p.credential.granted {
                "Using the key your admin shares. Add your own account to use that first."
            } else {
                "Using a saved key. Add an account to manage keys here."
            }
        } else {
            accounts::empty_card_text(&methods)
        };
        body.push(parts::note(k, message));
    }
    let last = ordered.len().saturating_sub(1);
    for (index, account) in ordered.into_iter().enumerate() {
        body.push(account_row(s, k, p, account, index, last, signs_in));
    }
    col().w_full().gap(8.0).children(body)
}

#[allow(clippy::too_many_arguments)]
fn account_row(
    s: &App,
    k: &Kit,
    p: &ProviderStatus,
    account: &ProviderAccount,
    index: usize,
    last: usize,
    signs_in: bool,
) -> El {
    let can_write = s.session.can_admin();
    let state = accounts::state_of(account);
    let label = accounts::display_label(account);
    let enabled = state != AccountState::Disabled;
    let key = format!("{}/{}", p.id, account.id);
    let working = s.session.accounts_ui.busy.as_deref() == Some(key.as_str());
    let ids = || (p.id.clone(), account.id.clone());

    let mut meta = accounts::auth_kind_label(&account.auth_kind).to_owned();
    if let Some(identity) = accounts::identity_line(account) {
        meta.push_str(" · ");
        meta.push_str(&identity);
    }
    let (pid, aid) = ids();
    let up = parts::icon_button(
        k,
        &format!("account-up-{key}"),
        &icons::CHEVRON_UP,
        &format!("Move {label} up"),
        !can_write || index == 0,
        move |a, _| a.session.move_account(&pid, &aid, accounts::Move::Up),
    );
    let (pid, aid) = ids();
    let down = parts::icon_button(
        k,
        &format!("account-down-{key}"),
        &icons::CHEVRON_DOWN,
        &format!("Move {label} down"),
        !can_write || index == last,
        move |a, _| a.session.move_account(&pid, &aid, accounts::Move::Down),
    );
    let (pid, aid) = ids();
    let main = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .min_h(36.0)
        .child(up)
        .child(down)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(parts::body(k, &format!("{}. {label}", index + 1)))
                .child(
                    text(meta)
                        .font(k.ty.ui_compact)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        )
        .child(parts::chip(k, state.tone(), state.label()))
        .child(
            Switch::new(enabled)
                .key(format!("account-on-{key}"))
                .label(format!("Use {label}"))
                .hide_label()
                .disabled(!can_write)
                .on_toggle(move |a: &mut App| a.session.set_account_disabled(&pid, &aid, enabled))
                .build(k),
        );

    let mut actions = Vec::new();
    let (pid, aid) = ids();
    actions.push(parts::styled(
        k,
        &format!("account-test-{key}"),
        if working { "Checking" } else { "Test" },
        ButtonVariant::Ghost,
        !can_write || working,
        move |a, _| a.session.test_account(&pid, &aid),
    ));
    if QUOTA_KINDS.contains(&p.kind.as_str()) {
        let (pid, aid) = ids();
        actions.push(parts::styled(
            k,
            &format!("account-quota-{key}"),
            "Refresh quota",
            ButtonVariant::Ghost,
            !can_write || working,
            move |a, _| a.session.refresh_account_quota(&pid, &aid),
        ));
    }
    if signs_in && account.auth_kind != "api_key" {
        let pid = p.id.clone();
        actions.push(parts::styled(
            k,
            &format!("account-again-{key}"),
            "Sign in again",
            ButtonVariant::Ghost,
            !can_write,
            move |a, _| {
                a.ui.providers.wipe_sheet();
                a.session.sign_in_now(&pid);
            },
        ));
    }
    let (pid, aid) = ids();
    actions.push(parts::styled(
        k,
        &format!("account-remove-{key}"),
        "Remove account",
        ButtonVariant::Ghost,
        !can_write,
        move |a, _| a.session.ask_remove_account(&pid, &aid),
    ));

    let mut body = col()
        .key(format!("account-{key}"))
        .w_full()
        .gap(4.0)
        .child(main);
    if let Some(test) = s.session.state.account_tests.get(&key) {
        let (tone, message) = provider_view::format_provider_test(test);
        body = body.child(parts::chip(k, tone, &message));
    }
    match account.quota.as_ref().and_then(accounts::quota_view) {
        Some(QuotaView::Meter(meter)) => {
            let mut line = meter.label.clone();
            if let Some(resets) = &meter.resets_at {
                line.push_str(&format!(". Resets {resets}"));
            }
            body = body
                .child(
                    Progress::new(Some(meter.percent_used as f32 / 100.0))
                        .label(line.clone())
                        .build(k),
                )
                .child(parts::note(k, &line));
        }
        Some(QuotaView::Note(note)) => body = body.child(parts::note(k, &note)),
        None => {}
    }
    if let Some(hint) = state.hint() {
        body = body.child(parts::note(k, hint));
    }
    body.child(parts::actions(actions))
}

/// Asks before an account is removed, and again when bots still use it.
pub fn confirms(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.session.accounts_ui;
    let label = |provider: &str, account: &str| {
        s.session
            .route_options()
            .account_label(provider, account)
            .unwrap_or_else(|| "this account".to_owned())
    };
    if let Some((provider, account, message)) = &ui.force_prompt {
        let (provider, account) = (provider.clone(), account.clone());
        parts::confirm(
            k,
            layer,
            "account-force",
            message,
            "Remove anyway",
            |a| a.session.cancel_remove_account(),
            move |a, _| a.session.remove_account(&provider, &account, true),
        );
    } else if let Some((provider, account)) = &ui.confirm_remove {
        let question = format!(
            "Remove {}? Its key or sign-in is deleted from your account.",
            label(provider, account)
        );
        let (provider, account) = (provider.clone(), account.clone());
        parts::confirm(
            k,
            layer,
            "account-confirm",
            &question,
            "Remove",
            |a| a.session.cancel_remove_account(),
            move |a, _| a.session.remove_account(&provider, &account, false),
        );
    }
}

/// Health strip and setup helper of a `claude-agent-sdk` card.
pub fn gateway(s: &App, k: &Kit, id: &str) -> El {
    let ui = &s.session.accounts_ui;
    let status = ui.gateway_statuses.get(id);
    let generated = ui.gateway_tokens.get(id);
    let busy = ui.gateway_busy.get(id).copied();
    let can_write = s.session.can_admin();
    let checking = busy == Some("status");
    let needs_fetch = status.is_none() && busy.is_none() && !ui.gateway_errors.contains_key(id);

    let mut head = row().w_full().gap(8.0).items_center().child(
        el().grow(1.0)
            .min_w(0.0)
            .child(parts::body(k, "Claude Agent service")),
    );
    if let Some(st) = status {
        if st.reachable && st.token_configured {
            head = head.child(parts::chip(k, Tone::Ok, "Claude Agent ready"));
            if st.cli_installed {
                head = head.child(parts::chip(k, Tone::Ok, "CLI ready"));
            }
        } else if st.reachable {
            head = head.child(parts::chip(k, Tone::Warn, "Needs sign-in"));
        } else {
            head = head.child(parts::chip(k, Tone::Danger, "Offline"));
        }
    } else if checking {
        head = head.child(parts::note(k, "Checking the service").role("status"));
    }
    let target = id.to_owned();
    head = head.child(parts::styled(
        k,
        &format!("gateway-refresh-{id}"),
        if checking { "Checking" } else { "Refresh" },
        ButtonVariant::Ghost,
        !can_write || busy.is_some(),
        move |a, _| a.session.check_gateway_status(&target),
    ));
    let mut body = vec![head];
    if let Some(message) = ui.gateway_errors.get(id) {
        body.push(parts::error(k, message));
    }
    let needs_setup = status.is_some_and(|st| !st.reachable || !st.token_configured);
    if needs_setup || generated.is_some() {
        let installing = status.is_some_and(|st| st.install_state.as_deref() == Some("installing"));
        body.push(parts::body(
            k,
            if installing {
                "SeraBot is installing the Claude Agent service"
            } else {
                "Claude Agent service is not running yet"
            },
        ));
        let detail = status
            .and_then(|st| {
                st.install_message
                    .clone()
                    .or_else(|| st.start_error.clone())
            })
            .unwrap_or_else(|| {
                "The server sets up and starts the service by itself. Check again in a moment."
                    .to_owned()
            });
        body.push(parts::note(k, &detail));
        let start = id.to_owned();
        let again = id.to_owned();
        let token = id.to_owned();
        body.push(parts::actions(vec![
            parts::styled(
                k,
                &format!("gateway-start-{id}"),
                "Start gateway",
                ButtonVariant::Neutral,
                !can_write || busy.is_some(),
                move |a, tx| {
                    let (job_id, done_id) = (start.clone(), start.clone());
                    remote::run(
                        a,
                        tx,
                        inbox,
                        move |credentials| {
                            remote::client(&credentials)?
                                .start_provider_gateway(&job_id)
                                .map(|_| ())
                                .map_err(|error| error.to_string())
                        },
                        move |a, _, _| a.session.check_gateway_status(&done_id),
                    );
                },
            ),
            parts::styled(
                k,
                &format!("gateway-again-{id}"),
                "Check again",
                ButtonVariant::Ghost,
                !can_write || busy.is_some(),
                move |a, _| a.session.check_gateway_status(&again),
            ),
            parts::styled(
                k,
                &format!("gateway-token-{id}"),
                if busy == Some("token") {
                    "Generating"
                } else {
                    "Rotate or generate token"
                },
                ButtonVariant::Ghost,
                !can_write || busy.is_some(),
                move |a, _| a.session.generate_gateway_token(&token),
            ),
        ]));
        if let Some(generated) = generated {
            // Shown once, on the server's own answer; dismissing drops it.
            if let Some(value) = &generated.token {
                body.push(parts::note(k, "One-time token (save it now, shown once):"));
                body.push(
                    text(value.clone())
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap()
                        .selectable(true),
                );
            }
            let mut actions = Vec::new();
            if !generated.startup_command.is_empty() {
                let command = generated.startup_command.clone();
                body.push(parts::note(k, "Start the gateway with:"));
                body.push(
                    text(command.clone())
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap()
                        .selectable(true),
                );
                actions.push(sheet::copy_button(
                    k,
                    &format!("gateway-copy-{id}"),
                    "Copy command",
                    command,
                ));
            }
            let target = id.to_owned();
            actions.push(parts::ghost(
                k,
                &format!("gateway-dismiss-{id}"),
                "Dismiss",
                move |a, _| a.session.dismiss_gateway_token(&target),
            ));
            body.push(parts::actions(actions));
        }
    }
    if s.session.is_admin() && status.is_some_and(|st| st.default_cli_login) {
        let target = id.to_owned();
        body.push(parts::note(
            k,
            "An existing Claude CLI login is available on this gateway.",
        ));
        body.push(parts::styled(
            k,
            &format!("gateway-import-{id}"),
            if busy == Some("import") {
                "Connecting"
            } else {
                "Connect existing Claude login"
            },
            ButtonVariant::Neutral,
            !can_write || busy.is_some(),
            move |a, _| a.session.import_gateway_cli(&target),
        ));
    }
    let mut strip = col()
        .key(format!("gateway-{id}"))
        .w_full()
        .gap(8.0)
        .children(body);
    if needs_fetch {
        let target = id.to_owned();
        strip = strip.on_mount(move |a: &mut App, _| a.session.check_gateway_status(&target));
    }
    strip
}
