//! Sign-in flows, plugin accounts, per-tool switches and the GitHub card.

use rune::{El, Tx, col, row, text};
use rune_kit::{ButtonVariant, Kit, Progress, Switch, TextInput};
use serabot_desktop::integrations::{account_tone, github_tone};
use serabot_desktop::marketplace::{
    AccountAction, AccountState, DEFAULT_ACCOUNT, PluginDetail, valid_account_label,
};
use serabot_desktop::provider_flow::{FlowKind, FlowPhase, ProviderFlow, countdown_text};
use serabot_desktop::session::ToolsState;

use super::parts::{self, chip, note, styled};
use crate::app::{App, widgets};

/// A sign-in in progress (or just finished).
pub fn flow_panel(
    s: &App,
    k: &Kit,
    flow: &ProviderFlow,
    retry: impl Fn(&mut App) + Clone + 'static,
) -> El {
    let elapsed = s.session.mcp_ui.flow_elapsed();
    let mut out = col().w_full().gap(8.0).child(
        text(flow.headline().to_owned())
            .font(k.ty.body_medium)
            .color(k.c.text_base)
            .wrap(),
    );
    if flow.phase == FlowPhase::Starting {
        out = out.child(note(k, "One moment"));
    }
    if flow.phase == FlowPhase::Waiting
        && let Some(code) = &flow.user_code
    {
        out = out.child(
            text(code.clone())
                .font(k.ty.mono)
                .color(k.c.text_base)
                .label("Sign-in code"),
        );
    }
    if let Some(detail) = flow.detail() {
        out = out.child(note(k, &detail));
    }
    if !flow.phase.is_final() {
        if flow.phase == FlowPhase::Waiting {
            let remaining = flow.remaining_secs(elapsed);
            out = out
                .child(note(k, &format!("{} left", countdown_text(remaining))))
                .child(
                    Progress::new(Some(flow.elapsed_percent(elapsed) as f32 / 100.0))
                        .label("Time used")
                        .build(k),
                )
                .child(note(
                    k,
                    if flow.kind == FlowKind::Device {
                        "Waiting for approval…"
                    } else {
                        "Waiting for the browser…"
                    },
                ));
        }
        let mut buttons = Vec::new();
        if let Some(url) = flow.url.clone() {
            let open = url.clone();
            buttons.push(parts::button(k, "flow-open", "Open page", move |a, _| {
                a.session.open_in_browser(open.clone());
            }));
            if flow.kind == FlowKind::Browser {
                out = out.child(text(url).font(k.ty.ui_compact).color(k.c.text_muted).wrap());
            }
        }
        if let Some(code) = flow.user_code.clone() {
            buttons.push(parts::button(
                k,
                "flow-copy",
                "Copy code",
                move |_, tx: &mut Tx| tx.copy(code.clone()),
            ));
        }
        buttons.push(parts::ghost(k, "flow-cancel", "Cancel sign-in", |a, _| {
            a.session.cancel_mcp_signin();
        }));
        out = out.child(parts::actions(buttons));
    } else if matches!(flow.phase, FlowPhase::Done { .. }) {
        out = out.child(parts::actions(vec![parts::button(
            k,
            "flow-done",
            "Done",
            |a, _| a.session.dismiss_mcp_flow(),
        )]));
    } else {
        out = out.child(parts::actions(vec![
            parts::button(k, "flow-retry", "Try again", move |a, _| retry(a)),
            parts::ghost(k, "flow-dismiss", "Dismiss", |a, _| {
                a.session.dismiss_mcp_flow();
            }),
        ]));
    }
    out
}

/// The accounts of an installed OAuth plugin.
pub fn accounts(s: &App, k: &Kit, detail: &PluginDetail) -> El {
    let slug = detail.plugin.slug.clone();
    let ui = &s.session.mcp_ui;
    let mut out = col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Accounts"));
    if let Some(error) = &ui.error {
        out = out.child(parts::error(k, error));
    }
    if let Some(notice) = &ui.notice {
        out = out.child(note(k, notice));
    }
    for account in detail.accounts() {
        let id = account.account_id.clone();
        let state: AccountState = account.state();
        let removing = ui.removing.as_ref() == Some(&(slug.clone(), id.clone()));
        let mut buttons = Vec::new();
        match state.action() {
            AccountAction::SignIn => {
                let (slug, id) = (slug.clone(), id.clone());
                buttons.push(parts::button(
                    k,
                    &format!("resign-{}", account.account_id),
                    "Sign in again",
                    move |a, _| {
                        a.session
                            .start_plugin_signin(slug.clone(), id.clone(), None, true);
                    },
                ));
            }
            AccountAction::Recheck => {
                let slug = slug.clone();
                buttons.push(parts::button(
                    k,
                    &format!("recheck-{}", account.account_id),
                    "Check again",
                    move |a, _| a.session.recheck_plugin(&slug),
                ));
            }
            AccountAction::None => {}
        }
        let (ask_slug, ask_id) = (slug.clone(), id.clone());
        buttons.push(styled(
            k,
            &format!("remove-{}", account.account_id),
            if removing { "Removing…" } else { "Remove" },
            ButtonVariant::Ghost,
            removing,
            move |a, _| a.session.ask_remove_plugin_account(&ask_slug, &ask_id),
        ));
        let mut entry = col().key(format!("account-{id}")).w_full().gap(4.0).child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(account.title().to_owned())
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(chip(k, account_tone(state), state.label())),
        );
        entry = entry.child(note(k, state.hint()));
        if let Some(line) = account.error_line() {
            entry = entry.child(parts::error(k, &line));
        }
        out = out.child(entry.child(parts::actions(buttons)));
    }
    if let Some(flow) = ui.plugin_flow(&slug) {
        let account = ui.flow_account().unwrap_or(DEFAULT_ACCOUNT).to_owned();
        let renew = detail.accounts().iter().any(|a| a.account_id == account);
        let slug = slug.clone();
        out = out.child(flow_panel(s, k, flow, move |a| {
            a.session
                .start_plugin_signin(slug.clone(), account.clone(), None, renew);
        }));
    } else if detail.accounts().is_empty() {
        if let Some(offer) = detail.sign_in_offer() {
            let slug = slug.clone();
            out = out
                .child(note(
                    k,
                    "Opens your browser. Your password never reaches SeraBot.",
                ))
                .child(parts::actions(vec![parts::primary(
                    k,
                    "plugin-signin",
                    offer.label,
                    move |a, _| {
                        a.session.start_plugin_signin(
                            slug.clone(),
                            offer.account_id.clone(),
                            None,
                            offer.renew,
                        );
                    },
                )]));
        }
    } else if let Some(offer) = detail.add_account_offer() {
        let st = &s.ui.integrations;
        let label = st.account_label.text.trim();
        let ok = label.is_empty() || valid_account_label(label);
        let input = TextInput::new(&st.account_label)
            .label("Account label (optional)")
            .placeholder("Account label (optional)")
            .width(None)
            .max_len(60)
            .on_edit(|a: &mut App| &mut a.ui.integrations.account_label)
            .build(k);
        let slug = slug.clone();
        let text_value = label.to_owned();
        out = out.child(input).child(parts::actions(vec![styled(
            k,
            "add-account",
            offer.label,
            ButtonVariant::Neutral,
            !ok,
            move |a, _| {
                let label = (!text_value.is_empty()).then(|| text_value.clone());
                a.ui.integrations.account_label = Default::default();
                a.session.start_plugin_signin(
                    slug.clone(),
                    offer.account_id.clone(),
                    label,
                    offer.renew,
                );
            },
        )]));
    }
    out
}

/// Which tools run without asking.
pub fn tools(s: &App, k: &Kit, slug: &str) -> El {
    let owned = slug.to_owned();
    let mut head = col()
        .w_full()
        .gap(4.0)
        .child(widgets::section_title(k, "Tools"))
        .child(note(
            k,
            "Choose which tools your bots may run without asking you. Anything that changes data asks first unless you switch it on, and a tool that can delete always asks.",
        ));
    let view = s.session.mcp_ui.tools.as_ref().filter(|v| v.slug == slug);
    if view.is_none() && s.session.credentials.is_some() {
        head = head
            .on_mount(move |a: &mut App, _: &mut Tx| a.session.load_plugin_tools(owned.clone()));
    }
    let mut out = col()
        .key(format!("tools-{slug}"))
        .w_full()
        .gap(8.0)
        .child(head);
    let Some(view) = view else {
        return out.child(note(k, "Loading tools…"));
    };
    if let Some(error) = &view.error {
        out = out.child(parts::error(k, error));
    }
    match &view.state {
        ToolsState::Loading => return out.child(note(k, "Loading tools…")),
        ToolsState::Failed(message) => {
            let slug = slug.to_owned();
            return out
                .child(parts::error(k, message))
                .child(parts::actions(vec![parts::button(
                    k,
                    "tools-retry",
                    "Try again",
                    move |a, _| a.session.load_plugin_tools(slug.clone()),
                )]));
        }
        ToolsState::Ready => {}
    }
    let free = view.rows.iter().filter(|r| r.runs_without_asking()).count();
    out = out.child(note(
        k,
        &format!("{free} of {} run without asking.", view.rows.len()),
    ));
    for tool in &view.rows {
        let runs = tool.runs_without_asking();
        let (slug, name) = (slug.to_owned(), tool.name.clone());
        let mut switch = Switch::new(runs)
            .key(format!("tool-{}", tool.name))
            .label(format!("Run {} without asking", tool.name))
            .hide_label();
        if !tool.locked() {
            switch = switch.on_toggle(move |a: &mut App| a.session.flip_plugin_tool(&slug, &name));
        }
        out = out.child(
            row()
                .key(format!("row-{}", tool.name))
                .w_full()
                .min_h(44.0)
                .gap(12.0)
                .items_center()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(tool.name.clone())
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .truncate(),
                        )
                        .child(note(k, tool.note()))
                        .child(note(k, &tool.description)),
                )
                .child(note(k, if runs { "Runs freely" } else { "Asks first" }))
                .child(switch.build(k).disabled(tool.locked())),
        );
    }
    out
}

/// "Sign in with GitHub", with its flow.
pub fn github(s: &App, k: &Kit) -> El {
    let ui = &s.session.mcp_ui;
    let mut head = col()
        .w_full()
        .child(widgets::section_title(k, "Sign in with GitHub"));
    if s.session.credentials.is_some()
        && ui.github.is_none()
        && !ui.github_busy
        && ui.github_error.is_none()
    {
        head = head.on_mount(|a: &mut App, _: &mut Tx| a.session.load_github());
    }
    let mut out = col().w_full().gap(8.0).child(head);
    if let Some(error) = &ui.github_error {
        out = out
            .child(parts::error(k, error))
            .child(parts::actions(vec![parts::button(
                k,
                "github-retry",
                "Retry",
                |a, _| a.session.load_github(),
            )]));
    }
    let Some(view) = &ui.github else {
        return out.child(note(k, "Checking your GitHub sign-in…"));
    };
    out = out
        .child(row().child(chip(k, github_tone(view.state()), view.badge())))
        .child(note(k, view.hint()));
    if let Some(line) = view.login_line() {
        out = out.child(parts::body(k, &line));
    }
    if let Some(flow) = ui.github_flow() {
        return out.child(flow_panel(s, k, flow, |a| a.session.start_github_signin()));
    }
    let mut buttons = Vec::new();
    if view.can_sign_in() {
        let expired = view.can_disconnect();
        buttons.push(parts::button(
            k,
            "github-signin",
            if expired {
                "Sign in again"
            } else {
                "Get a code"
            },
            |a, _| a.session.start_github_signin(),
        ));
    }
    if view.can_disconnect() {
        buttons.push(styled(
            k,
            "github-disconnect",
            "Disconnect",
            ButtonVariant::Danger,
            ui.github_busy,
            |a, _| a.session.ask_disconnect_github(),
        ));
    }
    out.child(parts::actions(buttons))
}

/// The confirmations `Session` itself holds (account removal, GitHub).
pub fn session_confirms(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.session.mcp_ui;
    if let Some((slug, account)) = &ui.confirm_remove {
        let title = s
            .session
            .state
            .marketplace_detail
            .as_ref()
            .filter(|d| &d.plugin.slug == slug)
            .and_then(|d| d.accounts().iter().find(|a| &a.account_id == account))
            .map_or_else(|| account.clone(), |a| a.title().to_owned());
        let slug = slug.clone();
        let account = account.clone();
        parts::confirm(
            k,
            layer,
            "confirm-account",
            &format!(
                "Sign out of {title}? The service is asked to revoke access, and the sign-in is deleted here either way."
            ),
            "Sign out",
            |a| a.session.cancel_remove_plugin_account(),
            move |a, _| a.session.remove_plugin_account(&slug, &account),
        );
    }
    if ui.confirm_disconnect {
        parts::confirm(
            k,
            layer,
            "confirm-github",
            "Disconnect GitHub? Your sign-in is deleted here, and GitHub's page for removing the app opens so you can finish there.",
            "Disconnect",
            |a| a.session.cancel_disconnect_github(),
            |a, _| a.session.disconnect_github(),
        );
    }
}
