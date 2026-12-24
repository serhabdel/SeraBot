//! The Add account sheet: a key, a browser sign-in or a device code.

use rune::{El, col, row, text};
use rune_kit::{ButtonVariant, Kit, SegmentedControl, TextInput};
use serabot_desktop::provider_accounts::{self as accounts, AddMethod};
use serabot_desktop::provider_flow::{self, FlowKind, FlowPhase, ProviderFlow, StepState};
use serabot_desktop::session::Session;
use serabot_desktop::{ProviderStatus, provider_view};

use super::cards;
use crate::app::pages::integrations::parts::{self, wipe};
use crate::app::{theme, App, icons};

pub fn copy_button(k: &Kit, key: &str, label: &str, value: String) -> El {
    parts::ghost(k, key, label, move |_, tx| tx.copy(value.clone()))
}

fn close(app: &mut App) {
    app.ui.providers.wipe_sheet();
    app.session.close_add_account();
}

/// Sends the typed key to the session, then drops the page's copy.
fn add_key(app: &mut App) {
    let ui = &mut app.ui.providers;
    let key = ui.key.text.trim().to_owned();
    if key.is_empty() || !app.session.can_admin() {
        return;
    }
    app.session.accounts_ui.key = key;
    app.session.accounts_ui.label = ui.label.text.trim().to_owned();
    app.session.add_account_with_key();
    if app.session.accounts_ui.sheet_error.is_none() {
        let ui = &mut app.ui.providers;
        wipe(&mut ui.key);
        wipe(&mut ui.label);
        ui.key_revealed = false;
    }
}

pub fn account_sheet(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.session.accounts_ui;
    let Some(provider) = ui
        .sheet_provider
        .as_deref()
        .and_then(|id| s.session.state.providers.iter().find(|p| p.id == id))
    else {
        return;
    };
    let preset = provider_view::preset_of(provider);
    let methods = accounts::add_methods(provider, preset);
    let method = ui.method;
    let can_write = s.session.can_admin();
    let adding = ui.busy.as_deref().is_some_and(|key| key.ends_with("/new"));
    let gateway = provider.kind == "claude-agent-sdk";
    let name = cards::title(provider);
    let heading = if gateway {
        "Add a Claude account".to_owned()
    } else {
        format!("Add account to {name}")
    };
    let claude_view = gateway && method == Some(AddMethod::Browser);
    let mut body = Vec::new();
    if let Some(risk) = accounts::risk_text(provider, preset) {
        body.push(parts::warning(k, &risk));
    }
    if let Some(notice) = accounts::kind_mismatch_notice(provider) {
        body.push(parts::warning(k, notice));
    }
    if gateway && !claude_view {
        body.push(parts::ghost(
            k,
            "claude-back",
            "Back to Sign in with Claude",
            |a, _| a.session.set_add_method(AddMethod::Browser),
        ));
    }
    if !gateway && methods.len() > 1 {
        let labels: Vec<&str> = methods.iter().map(|m| m.label()).collect();
        let active = methods.iter().position(|m| Some(*m) == method);
        let picks = methods.clone();
        body.push(
            SegmentedControl::new(&labels, active)
                .key("add-method")
                .label("How to add the account")
                .fit()
                .on_pick(move |a: &mut App, index, _| {
                    if let Some(choice) = picks.get(index) {
                        a.session.set_add_method(*choice);
                    }
                })
                .build(k),
        );
    }
    if !claude_view && let Some(message) = &ui.sheet_error {
        body.push(parts::error(k, message));
    }
    let mut footer_primary = None;
    match method {
        Some(choice @ (AddMethod::Key | AddMethod::SetupToken)) => {
            key_form(s, k, provider, choice, gateway, &mut body);
            let off = !can_write || adding || s.ui.providers.key.text.trim().is_empty();
            footer_primary = Some(parts::styled(
                k,
                "account-submit",
                if adding { "Adding" } else { "Add account" },
                ButtonVariant::Submit,
                off,
                |a, _| add_key(a),
            ));
        }
        Some(AddMethod::Browser) if gateway => claude_sign_in(s, k, provider, &mut body),
        Some(choice @ (AddMethod::Browser | AddMethod::Device)) => {
            flow_panel(s, k, provider, choice, &name, &mut body);
        }
        None => body.push(parts::note(
            k,
            "This provider has no way to add an account here.",
        )),
    }
    let done = ui.flow.as_ref().is_some_and(|f| f.phase.is_final());
    let mut footer = row().w_full().gap(8.0).justify_end().child(parts::ghost(
        k,
        "account-close",
        if done { "Done" } else { "Cancel" },
        |a, _| close(a),
    ));
    if let Some(primary) = footer_primary {
        footer = footer.child(primary);
    }
    parts::dialog(
        k,
        layer,
        "account-sheet",
        &heading,
        body,
        Some(footer),
        close,
    );
}

fn key_form(
    s: &App,
    k: &Kit,
    provider: &ProviderStatus,
    choice: AddMethod,
    gateway: bool,
    body: &mut Vec<El>,
) {
    let ui = &s.ui.providers;
    let setup = choice == AddMethod::SetupToken;
    body.push(parts::labelled(
        k,
        "Label",
        TextInput::new(&ui.label)
            .label("Label")
            .placeholder("Work, Personal, Spare")
            .max_len(64)
            .width(None)
            .on_edit(|a: &mut App| &mut a.ui.providers.label)
            .build(k),
    ));
    body.push(parts::note(k, Session::account_label_hint()));
    if setup {
        body.push(parts::body(
            k,
            "1. Run this on any computer signed in to Claude:",
        ));
        body.push(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text("claude setup-token")
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(true)
                        .grow(1.0),
                )
                .child(copy_button(
                    k,
                    "copy-setup",
                    "Copy command",
                    "claude setup-token".to_owned(),
                )),
        );
        body.push(parts::note(
            k,
            "Creates a 1-year subscription token, best for remote servers without a browser. It counts against your Claude Pro, Max or Ultra plan.",
        ));
    }
    let field = if setup {
        "2. Paste your setup token"
    } else if gateway {
        "Anthropic Console API key"
    } else {
        "API key"
    };
    let placeholder = if setup {
        "sk-ant-oat01-..."
    } else if gateway {
        "sk-ant-api..."
    } else {
        "Paste the key"
    };
    body.push(parts::secret(
        k,
        "account-key",
        field,
        &ui.key,
        placeholder,
        ui.key_revealed,
        |a| &mut a.ui.providers.key,
        |a| a.ui.providers.key_revealed = !a.ui.providers.key_revealed,
        |a, _| add_key(a),
    ));
    body.push(parts::note(
        k,
        if setup {
            "Stored only in this gateway's isolated profile, never shown again."
        } else if gateway {
            "Pay-as-you-go Console API key, or monthly API credits from Max, Ultra or Team. Stored in an isolated profile, never shown again."
        } else {
            "Saved to your account only, encrypted. It is never shown again."
        },
    ));
    if !setup
        && let Some(url) = provider_view::preset_of(provider)
            .map(|p| p.key_url)
            .filter(|url| !url.is_empty())
    {
        body.push(parts::ghost(
            k,
            "account-get-key",
            "Get a key",
            move |a, _| {
                a.session.open_in_browser(url.to_owned());
            },
        ));
    }
}

fn start(k: &Kit, label: &str, provider: &ProviderStatus, method: AddMethod, off: bool) -> El {
    let (id, kind) = (provider.id.clone(), provider.kind.clone());
    parts::styled(
        k,
        "signin-start",
        label,
        ButtonVariant::Submit,
        off,
        move |a, _| {
            a.session
                .start_provider_signin(id.clone(), kind.clone(), method)
        },
    )
}

fn flow_panel(
    s: &App,
    k: &Kit,
    provider: &ProviderStatus,
    method: AddMethod,
    name: &str,
    body: &mut Vec<El>,
) {
    let can_write = s.session.can_admin();
    let device = method == AddMethod::Device;
    let code_flow = device && provider.kind != "mistral";
    let Some(flow) = &s.session.accounts_ui.flow else {
        body.push(parts::body(
            k,
            if code_flow {
                "Sign in with a one-time code"
            } else {
                "Sign in with your browser"
            },
        ));
        body.push(parts::note(
            k,
            &if code_flow {
                format!(
                    "You get a short code to type on {name}'s own page. This window updates when it is approved."
                )
            } else {
                format!("Your browser opens {name}'s sign-in page. Sign in there, then come back.")
            },
        ));
        body.push(start(
            k,
            if code_flow {
                "Get a code"
            } else {
                "Open browser"
            },
            provider,
            method,
            !can_write,
        ));
        return;
    };
    let waiting = flow.phase == FlowPhase::Waiting;
    body.push(parts::body(k, flow.headline()).role("status"));
    if flow.phase == FlowPhase::Starting {
        body.push(parts::note(k, "One moment"));
    }
    if waiting && let Some(code) = &flow.user_code {
        body.push(
            text(code.clone())
                .font(theme::CODE_HERO)
                .color(k.c.text_base)
                .label("One-time code")
                .selectable(true),
        );
    }
    if let Some(detail) = flow.detail() {
        body.push(parts::note(k, &detail));
    }
    if waiting {
        let elapsed = s.session.accounts_ui.flow_elapsed();
        body.push(parts::note(
            k,
            &if flow.kind == FlowKind::Device {
                format!(
                    "{} left. Waiting for approval.",
                    provider_flow::countdown_text(flow.remaining_secs(elapsed))
                )
            } else {
                "Waiting for approval.".to_owned()
            },
        ));
        let mut actions = Vec::new();
        if let Some(url) = flow.url.clone() {
            actions.push(parts::button(k, "signin-open", "Open page", move |a, _| {
                a.session.open_in_browser(url.clone());
            }));
        }
        if let Some(code) = flow.user_code.clone() {
            actions.push(copy_button(k, "signin-copy", "Copy code", code));
        }
        actions.push(parts::ghost(
            k,
            "signin-cancel",
            "Cancel sign-in",
            |a, _| {
                a.session.cancel_provider_signin();
            },
        ));
        body.push(parts::actions(actions));
        if (flow.kind != FlowKind::Device || flow.user_code.is_none())
            && let Some(url) = &flow.url
        {
            body.push(parts::note(k, url).selectable(true));
        }
    }
    if flow.phase == FlowPhase::Cancelled || failed(flow) {
        body.push(start(k, "Try again", provider, method, !can_write));
    }
}

fn failed(flow: &ProviderFlow) -> bool {
    matches!(
        flow.phase,
        FlowPhase::Denied(_) | FlowPhase::Failed(_) | FlowPhase::Expired
    )
}

/// "Sign in with Claude": one primary action, three steps, a paste-code
/// fallback and the other ways to add an account.
fn claude_sign_in(s: &App, k: &Kit, provider: &ProviderStatus, body: &mut Vec<El>) {
    let ui = &s.session.accounts_ui;
    let can_write = s.session.can_admin();
    let flow = ui.flow.as_ref();
    let running = flow.is_some_and(|f| !f.phase.is_final());
    let done = flow.is_some_and(|f| matches!(f.phase, FlowPhase::Done { .. }));
    let bad = flow.is_some_and(failed);
    let reason = ui.sheet_error.clone().or_else(|| {
        flow.filter(|_| bad)
            .map(|f| f.detail().unwrap_or_else(|| f.headline().to_owned()))
    });
    if !done {
        body.push(parts::note(
            k,
            "Use your Claude Pro, Max or Ultra plan. You approve in your browser; this window finishes by itself.",
        ));
    }
    if let Some(reason) = reason {
        body.push(parts::error(k, &reason));
    }
    if !running && !done {
        body.push(start(
            k,
            if bad {
                "Try again"
            } else {
                "Sign in with Claude"
            },
            provider,
            AddMethod::Browser,
            !can_write,
        ));
    }
    if let Some(flow) = flow.filter(|_| running || done) {
        let identity = flow
            .account_id
            .as_deref()
            .and_then(|id| provider.accounts.iter().find(|a| a.id == id))
            .and_then(accounts::identity_line);
        for (index, (step, state)) in provider_flow::claude_steps(flow, identity.as_deref())
            .into_iter()
            .enumerate()
        {
            let word = match state {
                StepState::Todo => "To do",
                StepState::Active => "Now",
                StepState::Done => "Done",
            };
            body.push(parts::body(k, &format!("{}. {step} ({word})", index + 1)));
        }
    }
    if running {
        let mut actions = Vec::new();
        let waiting = flow.filter(|f| f.phase == FlowPhase::Waiting);
        if let Some(url) = waiting.and_then(|f| f.url.clone()) {
            actions.push(parts::button(
                k,
                "signin-open",
                "Open page again",
                move |a, _| a.session.open_in_browser(url.clone()),
            ));
        }
        actions.push(parts::ghost(
            k,
            "signin-cancel",
            "Cancel sign-in",
            |a, _| {
                a.session.cancel_provider_signin();
            },
        ));
        body.push(parts::actions(actions));
        if let Some(flow) = waiting
            && let Some(flow_id) = flow.flow_id.clone()
        {
            paste_code(s, k, provider, flow, flow_id, body);
        }
    }
    if !running && !done {
        let mut actions = Vec::new();
        if s.session.is_admin()
            && ui
                .gateway_statuses
                .get(&provider.id)
                .is_some_and(|status| status.default_cli_login)
        {
            let importing = ui.gateway_busy.get(&provider.id) == Some(&"import");
            let id = provider.id.clone();
            actions.push(parts::styled(
                k,
                "claude-server-login",
                if importing {
                    "Connecting"
                } else {
                    "Use the login already on the server"
                },
                ButtonVariant::Neutral,
                !can_write || importing,
                move |a, _| a.session.import_gateway_cli(&id),
            ));
        }
        actions.push(parts::ghost(k, "claude-setup", "Setup token", |a, _| {
            a.session.set_add_method(AddMethod::SetupToken);
        }));
        actions.push(parts::ghost(k, "claude-key", "API key", |a, _| {
            a.session.set_add_method(AddMethod::Key);
        }));
        body.push(parts::note(k, "Other ways to add an account"));
        body.push(parts::actions(actions));
    }
}

fn paste_code(
    s: &App,
    k: &Kit,
    provider: &ProviderStatus,
    flow: &ProviderFlow,
    flow_id: String,
    body: &mut Vec<El>,
) {
    let completing = s.session.accounts_ui.gateway_completing;
    let can_write = s.session.can_admin();
    body.push(parts::body(
        k,
        if flow.paste_only {
            "Paste the sign-in code"
        } else {
            "Browser showed a code, or did not finish?"
        },
    ));
    body.push(parts::note(
        k,
        "Approve on the code page, then paste the code#state it shows, or the whole localhost address from your browser.",
    ));
    if let Some(url) = flow.manual_url.clone() {
        body.push(parts::button(
            k,
            "signin-manual",
            "Open code page",
            move |a, _| {
                a.session.open_in_browser(url.clone());
            },
        ));
    }
    let id = provider.id.clone();
    let submit = move |a: &mut App| {
        let code = a.ui.providers.code.text.trim().to_owned();
        if code.is_empty() || !a.session.can_admin() || a.session.accounts_ui.gateway_completing {
            return;
        }
        wipe(&mut a.ui.providers.code);
        a.session
            .complete_gateway_signin(id.clone(), flow_id.clone(), code);
    };
    let again = submit.clone();
    body.push(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                col().grow(1.0).min_w(0.0).child(
                    TextInput::new(&s.ui.providers.code)
                        .label("Sign-in code")
                        .placeholder("code#state")
                        .secure()
                        .leading_icon(&icons::KEY)
                        .width(None)
                        .on_edit(|a: &mut App| &mut a.ui.providers.code)
                        .on_submit(move |a: &mut App, _| again(a))
                        .build(k),
                ),
            )
            .child(parts::styled(
                k,
                "signin-finish",
                if completing {
                    "Checking"
                } else {
                    "Finish sign-in"
                },
                ButtonVariant::Neutral,
                !can_write || completing || s.ui.providers.code.text.trim().is_empty(),
                move |a, _| submit(a),
            )),
    );
}
