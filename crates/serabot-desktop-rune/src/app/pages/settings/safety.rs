//! Approvals, standing grants, work limits, triage and the budget.

use std::time::{SystemTime, UNIX_EPOCH};

use rune::{El, TextEdit, col, row, text};
use rune_kit::{ButtonVariant, Kit};

use serabot_desktop::usage_insights::{
    BudgetMode, BudgetPolicyInput, BudgetStatus, FallbackRouteBody, format_cents,
};
use serabot_desktop::{Approval, ApprovalDecision, GovernanceExportCurrent};

use super::ui::{self, Tone};
use super::{Confirm, rules, watch};
use crate::app::{App, widgets};

#[derive(Default)]
pub struct Forms {
    calls: TextEdit,
    rounds: TextEdit,
    filter: TextEdit,
    /// The approval whose technical details are open.
    details: Option<String>,
    budget: TextEdit,
    budget_mode: Option<usize>,
    fallback_provider: TextEdit,
    fallback_model: TextEdit,
    gov_name: TextEdit,
    gov_description: TextEdit,
    gov_import_toml: TextEdit,
    gov_import_name: TextEdit,
}

pub fn load(app: &mut App) {
    app.session.refresh_approvals();
    app.session.load_turn_limits();
    load_triage(app);
    load_budget(app);
    load_governance_profiles(app);
    rules::load(app);
}

// Work limits.

fn mark(app: &mut App) {
    let forms = &app.ui.settings.safety;
    let dirty = !forms.calls.text.trim().is_empty() || !forms.rounds.text.trim().is_empty();
    let section = app.session.settings_section;
    app.session.mark_settings_dirty(section, dirty);
}

pub fn discard_limits(app: &mut App) {
    app.ui.settings.safety.calls = TextEdit::default();
    app.ui.settings.safety.rounds = TextEdit::default();
    app.session.state.turn_limits_error = None;
    mark(app);
}

/// An empty field keeps the current limit.
pub fn save_limits(app: &mut App) {
    let Some(view) = app.session.state.turn_limits else {
        app.session.state.turn_limits_error = Some("Wait for the limits to load first.".into());
        return;
    };
    let pick = |edit: &TextEdit, current: usize| {
        let typed = edit.text.trim();
        if typed.is_empty() {
            current.to_string()
        } else {
            typed.to_owned()
        }
    };
    let calls = pick(&app.ui.settings.safety.calls, view.max_tool_calls_per_turn);
    let rounds = pick(&app.ui.settings.safety.rounds, view.max_tool_rounds);
    if calls == view.max_tool_calls_per_turn.to_string()
        && rounds == view.max_tool_rounds.to_string()
    {
        discard_limits(app);
        return;
    }
    watch(app);
    app.session.save_turn_limits(&calls, &rounds);
}

pub fn reset_limits(app: &mut App) {
    discard_limits(app);
    watch(app);
    app.session.reset_turn_limits();
}

pub fn limits_card(app: &App, k: &Kit) -> El {
    let state = &app.session.state;
    let forms = &app.ui.settings.safety;
    let mut body = Vec::new();
    match &state.turn_limits {
        None => {
            if let Some(error) = &state.turn_limits_error {
                body.push(ui::error(
                    k,
                    &format!("Could not load your work limits. {error}"),
                ));
                body.push(ui::actions(vec![ui::neutral(k, "Retry", |s| {
                    watch(s);
                    s.session.state.turn_limits_error = None;
                    s.session.load_turn_limits();
                })]));
            } else {
                body.push(ui::small(k, "Loading your work limits\u{2026}"));
                body.push(ui::skeleton(k));
            }
        }
        Some(view) => {
            // New values from the server: what was typed has been applied.
            body.push(ui::once(
                format!(
                    "limits-applied-{}-{}-{}",
                    view.max_tool_calls_per_turn, view.max_tool_rounds, view.overridden
                ),
                |s, _| discard_limits(s),
            ));
            body.push(ui::body(
                k,
                serabot_desktop::media_view::limits_summary(view),
            ));
            if let Some(error) = &state.turn_limits_error {
                body.push(ui::error(k, error));
            }
            let input =
                |label: &str, edit: &TextEdit, current: usize, max: usize, lens: ui::Lens| {
                    col().w(220.0).gap(4.0).child(
                        rune_kit::Field::new()
                            .label(format!("{label} (up to {max})"))
                            .control(
                                rune_kit::TextInput::new(edit)
                                    .label(label.to_owned())
                                    .placeholder(current.to_string())
                                    .width(None)
                                    .on_edit(lens)
                                    .on_change(|s: &mut App, _| mark(s))
                                    .on_submit(|s: &mut App, _| save_limits(s))
                                    .build(k)
                                    .key(format!("input-{label}")),
                            )
                            .build(k),
                    )
                };
            body.push(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(12.0)
                    .child(input(
                        "Tool calls per turn",
                        &forms.calls,
                        view.max_tool_calls_per_turn,
                        view.ceiling.max_tool_calls_per_turn,
                        |s| &mut s.ui.settings.safety.calls,
                    ))
                    .child(input(
                        "Tool rounds per turn",
                        &forms.rounds,
                        view.max_tool_rounds,
                        view.ceiling.max_tool_rounds,
                        |s| &mut s.ui.settings.safety.rounds,
                    )),
            );
            let dirty = !forms.calls.text.trim().is_empty() || !forms.rounds.text.trim().is_empty();
            body.push(ui::small(
                k,
                if dirty {
                    "Unsaved limit changes. Save or discard them in the bar below."
                } else {
                    "Empty fields keep the current limit."
                },
            ));
            if view.overridden {
                body.push(ui::actions(vec![ui::neutral(k, "Reset to default", |s| {
                    s.ui.settings.confirm = Some(Confirm::ResetLimits)
                })]));
            }
        }
    }
    ui::card(
        k,
        "Bot work limits",
        "When a turn reaches a limit, the bot answers with what it has so far and offers Continue.",
        vec![],
        body,
    )
}

// Approvals and standing grants.

pub fn approve_always(app: &mut App, id: String) {
    app.session.decide(id, ApprovalDecision::Always);
}

/// Tools whose approval can never be remembered. Same list as the Dioxus app.
fn allows_standing_grant(tool: &str, summary: &str) -> bool {
    let lower = tool.trim().to_ascii_lowercase();
    !(matches!(
        lower.as_str(),
        "memory_delete"
            | "agentmail_send"
            | "telegram_send_document"
            | "onedrive_upload"
            | "local_write"
            | "local_export"
            | "pc_act"
            | "github_create_issue"
            | "github_comment_issue"
            | "todoist_add_task"
            | "todoist_complete_task"
            | "slack_post_message"
            | "whatsapp_send_message"
            | "whatsapp_send_template"
            | "browser_upload"
            | "browser_forget_logins"
            | "project_check"
            | "mail_send"
            | "mail_reply"
            | "mail_flag"
            | "mail_move"
            | "mail_delete"
            | "custom_tool_save"
            | "custom_tool_delete"
            | "routine_save"
            | "routine_toggle"
            | "routine_delete"
    ) || lower.starts_with("vault_")
        || lower.starts_with("plugin.")
        || lower.starts_with("custom_mcp.")
        || lower.starts_with("github_")
        || lower.contains("upload")
        || lower.contains("secret")
        || (lower == "browser_type" && summary.to_ascii_lowercase().contains("secret '")))
}

fn expiry(raw: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match serabot_desktop::workflows::epoch_secs(raw).map(|at| at - now) {
        None => String::new(),
        Some(left) if left <= 0 => "Expired".into(),
        Some(left) if left < 3600 => format!("Expires in {}m", (left / 60).max(1)),
        Some(left) if left < 86_400 => format!("Expires in {}h", left / 3600),
        Some(left) => format!("Expires in {}d", left / 86_400),
    }
}

fn approval_card(app: &App, k: &Kit, approval: &Approval) -> El {
    let (headline, details) = match approval.summary.split_once("\nPayload:") {
        Some((head, rest)) => (head.to_owned(), Some(format!("Payload:{rest}"))),
        None => (approval.summary.clone(), None),
    };
    let tier = approval.risk_tier.as_deref().unwrap_or("standard");
    let critical = tier.eq_ignore_ascii_case("critical");
    let risk = if critical {
        ui::chip(k, Tone::Danger, "Critical")
    } else if tier.eq_ignore_ascii_case("elevated") {
        ui::chip(k, Tone::Warn, "Elevated")
    } else {
        ui::chip(k, Tone::Muted, "Standard")
    };
    let id = approval.id.clone();
    let mut block = col()
        .key(format!("approval-{id}"))
        .w_full()
        .gap(8.0)
        .child(ui::divider(k))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .items_center()
                .child(ui::strong(k, approval.tool.clone()))
                .child(risk)
                .child(ui::small(k, expiry(&approval.expires_at))),
        )
        .child(ui::body(k, headline));
    let open = app.ui.settings.safety.details.as_deref() == Some(approval.id.as_str());
    let mut buttons = Vec::new();
    let approve = id.clone();
    buttons.push(ui::row_button(
        k,
        format!("approve-{id}"),
        "Approve",
        ButtonVariant::Submit,
        true,
        move |s| {
            watch(s);
            s.session.decide(approve.clone(), ApprovalDecision::Once);
        },
    ));
    if !critical && allows_standing_grant(&approval.tool, &approval.summary) {
        let always = id.clone();
        buttons.push(ui::row_button(
            k,
            format!("always-{id}"),
            "Always allow",
            ButtonVariant::Neutral,
            true,
            move |s| s.ui.settings.confirm = Some(Confirm::AlwaysApprove(always.clone())),
        ));
    }
    let reject = id.clone();
    buttons.push(ui::row_button(
        k,
        format!("reject-{id}"),
        "Reject",
        ButtonVariant::Danger,
        true,
        move |s| {
            watch(s);
            s.session.decide(reject.clone(), ApprovalDecision::Deny);
        },
    ));
    if details.is_some() {
        let toggle = id.clone();
        buttons.push(ui::row_button(
            k,
            format!("details-{id}"),
            if open { "Hide details" } else { "Show details" },
            ButtonVariant::Ghost,
            true,
            move |s| {
                let open = &mut s.ui.settings.safety.details;
                *open = if open.as_deref() == Some(toggle.as_str()) {
                    None
                } else {
                    Some(toggle.clone())
                };
            },
        ));
    }
    if open && let Some(details) = details {
        block = block.child(
            text(details)
                .font(k.ty.small.mono())
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    block.child(ui::actions(buttons))
}

fn approvals_card(app: &App, k: &Kit) -> El {
    let state = &app.session.state;
    let forms = &app.ui.settings.safety;
    let needle = forms.filter.text.trim().to_lowercase();
    let refresh = ui::ghost(k, "Refresh list", |s| {
        watch(s);
        s.session.refresh_approvals();
    })
    .key("approvals-refresh");
    let mut body = Vec::new();
    if !state.approvals_loaded {
        match &app.session.section_load_error {
            Some(error) => body.push(widgets::failed(k, error, |s| {
                watch(s);
                s.session.retry_section_load();
                s.session.refresh_approvals();
            })),
            None => body.push(ui::skeleton(k)),
        }
    } else {
        if state.approvals.len() > 3 {
            body.push(ui::field(
                k,
                "Filter approvals and grants",
                &forms.filter,
                "Tool or text",
                |s| &mut s.ui.settings.safety.filter,
            ));
        }
        let waiting: Vec<&Approval> = state
            .approvals
            .iter()
            .filter(|a| {
                needle.is_empty()
                    || a.tool.to_lowercase().contains(&needle)
                    || a.summary.to_lowercase().contains(&needle)
            })
            .collect();
        if waiting.is_empty() {
            body.push(ui::small(
                k,
                if state.approvals.is_empty() {
                    "Nothing is waiting. When a bot needs your OK, it shows up here."
                } else {
                    "No approval matches the filter."
                },
            ));
        }
        for approval in waiting {
            body.push(approval_card(app, k, approval));
        }
    }
    ui::card(k, "Waiting for you", "", vec![refresh], body)
}

fn grants_card(app: &App, k: &Kit) -> El {
    use serabot_desktop::standing_grants::{
        active_grants, grant_destination_label, grant_matches, short_hash,
    };
    let state = &app.session.state;
    let needle = app.ui.settings.safety.filter.text.clone();
    let mut body = Vec::new();
    if !state.standing_grants_loaded {
        body.push(ui::skeleton(k));
    } else if !state.standing_grants.supported {
        body.push(ui::small(
            k,
            "This server does not offer standing grants. Update the server to use them.",
        ));
    } else {
        let grants: Vec<_> = active_grants(&state.standing_grants)
            .into_iter()
            .filter(|g| grant_matches(g, &needle))
            .collect();
        if grants.is_empty() {
            body.push(ui::small(
                k,
                "No standing grants. Choose Always allow on an approval to create one.",
            ));
        }
        for grant in grants {
            let id = grant.id.clone();
            body.push(
                col().w_full().gap(8.0).child(ui::divider(k)).child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(ui::strong(k, grant.tool.clone()))
                                .child(ui::small(
                                    k,
                                    format!(
                                        "Destination: {} \u{b7} {} \u{b7} since {}",
                                        grant_destination_label(grant),
                                        short_hash(&grant.canonical_hash),
                                        grant.created_at.get(..10).unwrap_or(&grant.created_at),
                                    ),
                                )),
                        )
                        .child(ui::row_button(
                            k,
                            format!("revoke-{id}"),
                            "Revoke",
                            ButtonVariant::Neutral,
                            true,
                            move |s| {
                                s.ui.settings.confirm =
                                    Some(Confirm::RevokeStandingGrant(id.clone()))
                            },
                        )),
                ),
            );
        }
    }
    ui::card(
        k,
        "Standing grants",
        "Actions that run without asking because you chose Always allow.",
        vec![],
        body,
    )
}

// Triage.

fn fetch_triage(
    api: &serabot_desktop::ApiClient,
) -> Result<
    (
        serabot_desktop::TriageFeedRecord,
        Vec<serabot_desktop::WaitReplyTrackerRecord>,
    ),
    String,
> {
    let feed = api.list_triage().map_err(|e| e.to_string())?;
    // Older servers have no trackers: show none.
    let trackers = api.list_triage_trackers().unwrap_or_default();
    Ok((feed, trackers))
}

fn load_triage(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "triage",
        "Could not load triage.",
        |api, _| fetch_triage(api),
        |data, (feed, trackers)| {
            data.triage = Some(feed);
            data.trackers = trackers;
        },
    );
}

fn triage_act(app: &mut App, id: String, archive: bool) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "triage",
        "Could not update the item.",
        move |api, _| {
            if archive {
                api.archive_triage_item(&id).map_err(|e| e.to_string())?;
            } else {
                api.snooze_triage_item(&id, 3600)
                    .map_err(|e| e.to_string())?;
            }
            fetch_triage(api)
        },
        move |data, (feed, trackers)| {
            data.triage = Some(feed);
            data.trackers = trackers;
            data.ok(
                "triage",
                if archive {
                    "Archived."
                } else {
                    "Snoozed for 1h."
                },
            );
        },
    );
}

fn triage_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let refresh = ui::ghost(k, "Refresh", load_triage).key("triage-refresh");
    let mut body = Vec::new();
    match data.notes.get("triage") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    match &data.triage {
        None if data.is_busy("triage") => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(feed) => {
            body.push(ui::actions(vec![
                ui::chip(
                    k,
                    Tone::Danger,
                    format!("{} critical", feed.counts.critical),
                ),
                ui::chip(k, Tone::Warn, format!("{} elevated", feed.counts.elevated)),
                ui::chip(k, Tone::Muted, format!("{} standard", feed.counts.standard)),
            ]));
            if feed.items.is_empty() {
                body.push(ui::small(k, "Inbox zero. Nothing needs you right now."));
            }
            for item in &feed.items {
                let (snooze, archive) = (item.id.clone(), item.id.clone());
                body.push(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(ui::divider(k))
                        .child(ui::strong(k, item.subject.clone()))
                        .child(ui::small(
                            k,
                            format!(
                                "{} \u{b7} {} \u{b7} {}",
                                item.channel, item.urgency, item.snippet
                            ),
                        ))
                        .child(ui::actions(vec![
                            ui::row_button(
                                k,
                                format!("snooze-{}", item.id),
                                "Snooze 1h",
                                ButtonVariant::Neutral,
                                true,
                                move |s| triage_act(s, snooze.clone(), false),
                            ),
                            ui::row_button(
                                k,
                                format!("archive-{}", item.id),
                                "Archive",
                                ButtonVariant::Ghost,
                                true,
                                move |s| triage_act(s, archive.clone(), true),
                            ),
                        ])),
                );
            }
        }
    }
    for tracker in &data.trackers {
        body.push(ui::small(
            k,
            format!(
                "Waiting for a reply: watching {} on {} ({})",
                tracker.source_id, tracker.channel, tracker.status
            ),
        ));
    }
    ui::card(
        k,
        "Triage",
        "One calm lane across Mail, WhatsApp and Telegram, sorted by urgency. Nothing sends from here; replies still need your approval.",
        vec![refresh],
        body,
    )
}

// Budget.

const MODES: [BudgetMode; 3] = [
    BudgetMode::AlertOnly,
    BudgetMode::DowngradeRoutines,
    BudgetMode::PauseRoutines,
];

fn load_budget(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "budget",
        "Could not load the budget.",
        |api, _| api.budget().map_err(|e| e.to_string()),
        |data, envelope| data.budget = Some(envelope),
    );
}

fn fill_budget(app: &mut App) {
    let Some(policy) = app
        .ui
        .settings
        .remote
        .lock()
        .budget
        .as_ref()
        .and_then(|b| b.policy.clone())
    else {
        return;
    };
    let forms = &mut app.ui.settings.safety;
    let cents = policy.monthly_budget_cents.max(0);
    forms.budget = TextEdit::new(format!("{}.{:02}", cents / 100, cents % 100));
    forms.budget_mode = MODES.iter().position(|m| *m == policy.mode);
    let route = policy.fallback_route;
    forms.fallback_provider = TextEdit::new(
        route
            .as_ref()
            .map(|r| r.provider.clone())
            .unwrap_or_default(),
    );
    forms.fallback_model = TextEdit::new(route.map(|r| r.model).unwrap_or_default());
}

/// Dollars as typed, in cents. Empty means no budget.
fn parse_cents(raw: &str) -> Option<i64> {
    let raw = raw.trim().trim_start_matches('$');
    if raw.is_empty() {
        return Some(0);
    }
    let value: f64 = raw.parse().ok()?;
    (value.is_finite() && (0.0..=1_000_000.0).contains(&value))
        .then(|| (value * 100.0).round() as i64)
}

fn save_budget(app: &mut App) {
    let forms = &app.ui.settings.safety;
    let Some(cents) = parse_cents(&forms.budget.text) else {
        app.ui.settings.remote.lock().fail(
            "budget",
            "Enter the monthly budget as a number, like 25 or 25.50.",
        );
        return;
    };
    let mode = MODES[forms.budget_mode.unwrap_or(0).min(2)];
    let provider = forms.fallback_provider.text.trim().to_owned();
    let model = forms.fallback_model.text.trim().to_owned();
    if mode == BudgetMode::DowngradeRoutines && (provider.is_empty() || model.is_empty()) {
        app.ui
            .settings
            .remote
            .lock()
            .fail("budget", "Downgrading needs a fallback provider and model.");
        return;
    }
    let input = BudgetPolicyInput {
        mode: mode.as_str(),
        monthly_budget_cents: cents,
        fallback_route: (!provider.is_empty() && !model.is_empty()).then_some(FallbackRouteBody {
            provider,
            model,
            account: None,
        }),
    };
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "budget",
        "Could not save the budget.",
        move |api, _| {
            api.save_budget(&input).map_err(|e| e.to_string())?;
            api.budget().map_err(|e| e.to_string())
        },
        |data, envelope| {
            data.budget = Some(envelope);
            data.wrote("budget", "Budget saved.");
        },
    );
}

fn budget_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.safety;
    let refresh = ui::ghost(k, "Refresh", load_budget).key("budget-refresh");
    let mut body = Vec::new();
    match data.notes.get("budget") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    match &data.budget {
        None if data.is_busy("budget") => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(budget) => {
            let tone = match budget.status {
                BudgetStatus::Ok => Tone::Ok,
                BudgetStatus::Warning => Tone::Warn,
                BudgetStatus::Critical => Tone::Danger,
            };
            body.push(ui::actions(vec![ui::chip(k, tone, budget.status.label())]));
            body.push(ui::body(
                k,
                format!(
                    "Spent {} of {} this month ({:.0}%).",
                    format_cents(budget.spent_cents),
                    format_cents(budget.budget_cents),
                    budget.percent
                ),
            ));
            body.push(ui::once("budget-fill".into(), |s, _| fill_budget(s)));
            body.push(ui::field(
                k,
                "Monthly budget in dollars",
                &forms.budget,
                "0 means no budget",
                |s| &mut s.ui.settings.safety.budget,
            ));
            let labels: Vec<&str> = MODES.iter().map(|m| m.label()).collect();
            body.push(ui::choices(
                k,
                "budget-mode",
                "When the budget is reached",
                &labels,
                Some(forms.budget_mode.unwrap_or(0)),
                |s: &mut App, i, _| s.ui.settings.safety.budget_mode = Some(i),
            ));
            if forms.budget_mode == Some(1) {
                body.push(ui::field(
                    k,
                    "Fallback provider",
                    &forms.fallback_provider,
                    "Provider id",
                    |s| &mut s.ui.settings.safety.fallback_provider,
                ));
                body.push(ui::field(
                    k,
                    "Fallback model",
                    &forms.fallback_model,
                    "Model name",
                    |s| &mut s.ui.settings.safety.fallback_model,
                ));
            }
            body.push(ui::actions(vec![ui::neutral(
                k,
                "Save budget",
                save_budget,
            )]));
        }
    }
    ui::card(
        k,
        "Budget",
        "A monthly limit for your own model use.",
        vec![refresh],
        body,
    )
}

// Governance profiles.

fn load_governance_profiles(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not load governance profiles.",
        |api, _| api.list_governance_profiles().map_err(|e| e.to_string()),
        |data, profiles| data.governance_profiles = Some(profiles),
    );
}

fn gov_create(app: &mut App) {
    let forms = &app.ui.settings.safety;
    let name = forms.gov_name.text.trim().to_owned();
    let description = forms.gov_description.text.trim().to_owned();
    if name.is_empty() {
        app.ui
            .settings
            .remote
            .lock()
            .fail("governance", "Give the profile a name.");
        return;
    }
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not create the profile.",
        move |api, _| {
            api.create_governance_profile_from_current(&name, &description)
                .map_err(|e| e.to_string())?;
            api.list_governance_profiles().map_err(|e| e.to_string())
        },
        |data, profiles| {
            data.governance_profiles = Some(profiles);
            data.wrote("governance", "Profile created from current settings.");
        },
    );
}

fn gov_import(app: &mut App) {
    let forms = &app.ui.settings.safety;
    let name = forms.gov_import_name.text.trim().to_owned();
    let toml = forms.gov_import_toml.text.trim().to_owned();
    if name.is_empty() || toml.is_empty() {
        app.ui
            .settings
            .remote
            .lock()
            .fail("governance", "A name and TOML are required to import.");
        return;
    }
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not import the profile.",
        move |api, _| {
            api.import_governance_profile(&name, "", &toml)
                .map_err(|e| e.to_string())?;
            api.list_governance_profiles().map_err(|e| e.to_string())
        },
        |data, profiles| {
            data.governance_profiles = Some(profiles);
            data.wrote("governance", "Profile imported.");
        },
    );
}

fn gov_export(app: &mut App, id: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not export the profile.",
        move |api, _| {
            api.export_governance_profile(&id)
                .map_err(|e| e.to_string())
        },
        |data, toml| {
            data.governance_exported_toml = Some(GovernanceExportCurrent {
                toml,
                summary: Default::default(),
            });
            data.ok("governance", "Profile exported as TOML.");
        },
    );
}

fn gov_export_current(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not export current settings.",
        |api, _| api.export_current_governance().map_err(|e| e.to_string()),
        |data, exported| {
            data.governance_exported_toml = Some(exported);
            data.ok("governance", "Current settings exported as TOML.");
        },
    );
}

fn gov_preview(app: &mut App, id: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not preview the profile.",
        move |api, _| {
            api.apply_governance_profile(&id, true)
                .map_err(|e| e.to_string())
        },
        |data, report| data.governance_preview = Some(report),
    );
}

fn gov_apply(app: &mut App, id: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not apply the profile.",
        move |api, _| {
            api.apply_governance_profile(&id, false)
                .map_err(|e| e.to_string())
        },
        |data, report| {
            data.governance_preview = Some(report);
            data.ok("governance", "Profile applied.");
        },
    );
}

pub fn delete_governance_profile(app: &mut App, id: &str) {
    let id = id.to_owned();
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "governance",
        "Could not delete the profile.",
        move |api, _| {
            api.delete_governance_profile(&id)
                .map_err(|e| e.to_string())?;
            api.list_governance_profiles().map_err(|e| e.to_string())
        },
        |data, profiles| {
            data.governance_profiles = Some(profiles);
            data.wrote("governance", "Profile deleted.");
        },
    );
}

fn gov_summary_line(summary: &serabot_desktop::GovernanceProfileSummary) -> String {
    let mut parts = Vec::new();
    if summary.boundary_rules > 0 {
        parts.push(format!("{} boundary rule(s)", summary.boundary_rules));
    }
    if summary.safety_eval_cases > 0 {
        parts.push(format!("{} eval case(s)", summary.safety_eval_cases));
    }
    if summary.bot_configs > 0 {
        parts.push(format!("{} bot config(s)", summary.bot_configs));
    }
    if summary.turn_limits {
        parts.push("turn limits".to_owned());
    }
    if parts.is_empty() {
        "No governed settings".to_owned()
    } else {
        parts.join(" · ")
    }
}

fn governance_profiles_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.safety;
    let refresh = ui::ghost(k, "Refresh", load_governance_profiles).key("governance-refresh");
    let mut body = Vec::new();
    match data.notes.get("governance") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    match &data.governance_profiles {
        None if data.is_busy("governance") => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(profiles) => {
            if profiles.is_empty() {
                body.push(ui::small(
                    k,
                    "No saved profiles yet. Create one from your current settings or import TOML.",
                ));
            }
            for profile in profiles {
                let id = profile.id.clone();
                let name = profile.name.clone();
                let summary = gov_summary_line(&profile.summary);
                let updated = profile
                    .updated_at
                    .get(..10)
                    .unwrap_or(&profile.updated_at)
                    .to_owned();
                let buttons = vec![
                    ui::row_button(
                        k,
                        format!("gov-export-{id}"),
                        "Export",
                        ButtonVariant::Ghost,
                        true,
                        {
                            let id = id.clone();
                            move |s| gov_export(s, id.clone())
                        },
                    ),
                    ui::row_button(
                        k,
                        format!("gov-preview-{id}"),
                        "Preview",
                        ButtonVariant::Neutral,
                        true,
                        {
                            let id = id.clone();
                            move |s| gov_preview(s, id.clone())
                        },
                    ),
                    ui::row_button(
                        k,
                        format!("gov-apply-{id}"),
                        "Apply",
                        ButtonVariant::Submit,
                        true,
                        {
                            let id = id.clone();
                            move |s| gov_apply(s, id.clone())
                        },
                    ),
                    ui::row_button(
                        k,
                        format!("gov-delete-{id}"),
                        "Delete",
                        ButtonVariant::Danger,
                        true,
                        move |s| {
                            s.ui.settings.confirm =
                                Some(Confirm::DeleteGovernanceProfile(name.clone()))
                        },
                    ),
                ];
                body.push(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(ui::divider(k))
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(8.0)
                                .child(ui::strong(k, profile.name.clone()))
                                .child(ui::small(k, updated)),
                        )
                        .child(ui::small(k, summary))
                        .child(ui::actions(buttons)),
                );
            }
        }
    }
    // Dry-run preview report.
    if let Some(report) = &data.governance_preview {
        body.push(ui::divider(k));
        body.push(ui::strong(
            k,
            if report.dry_run {
                "Dry-run preview"
            } else {
                "Apply report"
            },
        ));
        body.push(ui::small(
            k,
            format!(
                "{} applied · {} skipped · {} error(s)",
                report.applied,
                report.skipped,
                report.errors.len()
            ),
        ));
        for change in &report.changes {
            body.push(ui::small(
                k,
                format!("{}: {} — {}", change.section, change.key, change.change),
            ));
        }
        for error in &report.errors {
            body.push(ui::error(k, error));
        }
    }
    // Exported TOML.
    if let Some(exported) = &data.governance_exported_toml {
        body.push(ui::divider(k));
        body.push(ui::strong(k, "Exported TOML"));
        body.push(
            text(exported.toml.clone())
                .font(k.ty.small.mono())
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    // Create from current.
    body.push(ui::divider(k));
    body.push(ui::strong(k, "Save current settings as a profile"));
    body.push(ui::field(
        k,
        "Profile name",
        &forms.gov_name,
        "My governance profile",
        |s| &mut s.ui.settings.safety.gov_name,
    ));
    body.push(ui::field(
        k,
        "Description",
        &forms.gov_description,
        "Optional",
        |s| &mut s.ui.settings.safety.gov_description,
    ));
    body.push(ui::actions(vec![ui::neutral(
        k,
        "Create from current",
        gov_create,
    )]));
    // Import TOML.
    body.push(ui::divider(k));
    body.push(ui::strong(k, "Import a profile from TOML"));
    body.push(ui::field(
        k,
        "Import name",
        &forms.gov_import_name,
        "Imported profile",
        |s| &mut s.ui.settings.safety.gov_import_name,
    ));
    body.push(ui::area(
        k,
        "Profile TOML",
        &forms.gov_import_toml,
        6,
        |s| &mut s.ui.settings.safety.gov_import_toml,
    ));
    body.push(ui::actions(vec![
        ui::neutral(k, "Export current as TOML", gov_export_current),
        ui::neutral(k, "Import TOML", gov_import),
    ]));
    ui::card(
        k,
        "Governance profiles",
        "Saved sets of boundary rules, eval cases, bot configs and work limits. Apply one to restore a known-good configuration.",
        vec![refresh],
        body,
    )
}

pub fn view(app: &App, k: &Kit) -> Vec<El> {
    vec![
        approvals_card(app, k),
        grants_card(app, k),
        rules::boundaries_card(app, k),
        rules::evals_card(app, k),
        limits_card(app, k),
        triage_card(app, k),
        budget_card(app, k),
        governance_profiles_card(app, k),
    ]
}
