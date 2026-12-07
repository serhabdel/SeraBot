//! Home / Today Command Center (v0.74.43; elevated UI + plan quota strip v0.74.46).
//!
//! Pinned at the top of the nav rail while Chat remains the default launch
//! destination. Surfaces pending approvals, active runs, unread mail,
//! recent chats, connected plan quotas, and quick-launch actions in one calm overview.

use dioxus::prelude::*;
use serabot_desktop::provider_accounts::{QuotaView, quota_view};
use serabot_desktop::session::{Section, Session, SettingsSection};
use serabot_desktop::theme::Tone;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{ApiClient, OverviewSummary};

use crate::ui::{Icon, human_provider};

async fn fetch_overview(session: Signal<Session>) -> Option<OverviewSummary> {
    let creds = session.read().credentials.clone()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let job = move |creds: std::sync::Arc<Credentials>| -> Option<OverviewSummary> {
        let client = ApiClient::new(creds.endpoint.clone(), creds.token.clone()).ok()?;
        client.overview().ok().flatten()
    };
    if std::thread::Builder::new()
        .name("serabot-home-overview".into())
        .spawn(move || {
            let _ = tx.send(job(creds));
        })
        .is_err()
    {
        return None;
    }
    rx.await.ok().flatten()
}

async fn set_automation_frozen(session: Signal<Session>, freeze: bool) -> Result<bool, String> {
    let creds = session
        .read()
        .credentials
        .clone()
        .ok_or_else(|| "Not signed in.".to_owned())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    if let Err(err) = std::thread::Builder::new()
        .name("serabot-home-freeze".into())
        .spawn(move || {
            let res = ApiClient::new(creds.endpoint.clone(), creds.token.clone())
                .map_err(|e| e.to_string())
                .and_then(|client| {
                    if freeze {
                        client
                            .freeze_automation(Some("Emergency pause from Today"))
                            .map(|st| st.frozen)
                            .map_err(|e| e.to_string())
                    } else {
                        client
                            .thaw_automation()
                            .map(|st| st.frozen)
                            .map_err(|e| e.to_string())
                    }
                });
            let _ = tx.send(res);
        })
    {
        return Err(format!("Could not start freeze request: {err}"));
    }
    rx.await
        .map_err(|_| "Request thread exited unexpectedly.".to_owned())?
}

#[derive(Clone, PartialEq)]
struct HomeQuotaItem {
    provider_label: String,
    account_label: String,
    percent_used: u32,
    detail: String,
    resets_at: Option<String>,
    tone: Tone,
}

#[component]
pub fn HomeView(session: Signal<Session>) -> Element {
    let mut session = session;
    let mut overview = use_signal(|| Option::<OverviewSummary>::None);
    let mut overview_loaded = use_signal(|| false);
    let mut freeze_busy = use_signal(|| false);
    let mut freeze_err = use_signal(|| Option::<String>::None);
    if !overview_loaded() && session.read().credentials.is_some() {
        overview_loaded.set(true);
        spawn(async move {
            if let Some(summary) = fetch_overview(session).await {
                overview.set(Some(summary));
            }
        });
    }
    let ov_snapshot = overview();
    let (
        display_name,
        approvals,
        active_runs,
        conversations,
        mail_unread,
        open_tasks,
        usage_report,
        quotas,
    ) = {
        let s = session.read();
        let name = s
            .state
            .user
            .as_ref()
            .map(|u| {
                if !u.display_name.trim().is_empty() {
                    u.display_name.clone()
                } else if !u.email.trim().is_empty() {
                    u.email.clone()
                } else {
                    "there".into()
                }
            })
            .unwrap_or_else(|| "there".into());
        let active_runs = serabot_desktop::runs::active_count(&s.state.runs.rows);
        let open_tasks = s
            .state
            .tasks
            .iter()
            .filter(|t| t.status != "done" && t.status != "completed")
            .count();
        let mut quotas = Vec::new();
        for provider in &s.state.providers {
            for account in &provider.accounts {
                if let Some(ref raw_quota) = account.quota
                    && let Some(QuotaView::Meter(meter)) = quota_view(raw_quota)
                {
                    quotas.push(HomeQuotaItem {
                        provider_label: human_provider(&provider.id),
                        account_label: account.label.clone(),
                        percent_used: meter.percent_used,
                        detail: meter.label,
                        resets_at: meter.resets_at,
                        tone: meter.tone,
                    });
                }
            }
        }
        (
            name,
            s.state.approvals.clone(),
            active_runs,
            s.state
                .conversations
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>(),
            *crate::ui_mail_actions::MAIL_UNREAD.read(),
            open_tasks,
            s.state.usage.clone(),
            quotas,
        )
    };

    rsx! {
        div { class: "page home-page",
            header { class: "page-head home-hero",
                div { class: "page-head-copy",
                    h1 { "Today \u{2014} {display_name}" }
                    p { class: "caption", "Everything waiting for you across chats, approvals, mail, and tasks." }
                }
                div { class: "page-head-actions",
                    if let Some(ref ov) = ov_snapshot {
                        if !ov.automation_frozen {
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                disabled: freeze_busy(),
                                onclick: move |_| {
                                    freeze_busy.set(true);
                                    freeze_err.set(None);
                                    spawn(async move {
                                        match set_automation_frozen(session, true).await {
                                            Ok(_) => {
                                                if let Some(summary) = fetch_overview(session).await {
                                                    overview.set(Some(summary));
                                                }
                                            }
                                            Err(err) => freeze_err.set(Some(err)),
                                        }
                                        freeze_busy.set(false);
                                    });
                                },
                                Icon { name: "shield", size: 14 }
                                if freeze_busy() { "Freezing..." } else { "Freeze Automation" }
                            }
                        }
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        onclick: move |_| session.write().open_section(Section::Chat),
                        Icon { name: "chat", size: 15 }
                        "Open Chat"
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| session.write().open_section(Section::Mail),
                        Icon { name: "send", size: 15 }
                        "Mail"
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| session.write().open_section(Section::Library),
                        Icon { name: "library", size: 15 }
                        "Library"
                    }
                }
            }

            if let Some(err) = freeze_err() {
                p { class: "inline-error", role: "alert", "{err}" }
            }

            if let Some(ref ov) = ov_snapshot {
                if ov.automation_frozen {
                    div { class: "freeze-banner", role: "alert",
                        div { class: "freeze-banner-copy",
                            Icon { name: "alert-circle", size: 16 }
                            div {
                                strong { "Automation Frozen" }
                                p { class: "caption",
                                    {ov.automation_freeze_reason.as_deref().unwrap_or("All scheduled routines are paused.")}
                                }
                            }
                        }
                        button {
                            class: "btn primary sm",
                            r#type: "button",
                            disabled: freeze_busy(),
                            onclick: move |_| {
                                freeze_busy.set(true);
                                freeze_err.set(None);
                                spawn(async move {
                                    match set_automation_frozen(session, false).await {
                                        Ok(_) => {
                                            if let Some(summary) = fetch_overview(session).await {
                                                overview.set(Some(summary));
                                            }
                                        }
                                        Err(err) => freeze_err.set(Some(err)),
                                    }
                                    freeze_busy.set(false);
                                });
                            },
                            if freeze_busy() { "Resuming..." } else { "Resume Automation" }
                        }
                    }
                }
            }

            div { class: "home-stats-grid",
                button {
                    class: if approvals.is_empty() { "stat-tile" } else { "stat-tile is-attention" },
                    r#type: "button",
                    onclick: move |_| session.write().open_settings_section(SettingsSection::Safety),
                    span { class: "stat-label", "Pending approvals" }
                    strong { class: "stat-value", "{approvals.len()}" }
                    span { class: "stat-hint", if approvals.is_empty() { "All clear" } else { "Review in Approvals & Grants" } }
                }
                button {
                    class: "stat-tile",
                    r#type: "button",
                    onclick: move |_| session.write().open_section(Section::Chat),
                    span { class: "stat-label", "Active runs" }
                    strong { class: "stat-value", "{active_runs}" }
                    span { class: "stat-hint", "Running or waiting" }
                }
                button {
                    class: "stat-tile",
                    r#type: "button",
                    onclick: move |_| session.write().open_section(Section::Mail),
                    span { class: "stat-label", "Unread mail" }
                    strong { class: "stat-value", "{mail_unread}" }
                    span { class: "stat-hint", "Open inbox" }
                }
                button {
                    class: "stat-tile",
                    r#type: "button",
                    onclick: move |_| session.write().open_section(Section::Tasks),
                    span { class: "stat-label", "Open tasks" }
                    strong { class: "stat-value", "{open_tasks}" }
                    span { class: "stat-hint", "View task list" }
                }
            }

            if let Some(ov) = ov_snapshot {
                div { class: "home-stats-grid",
                    button {
                        class: if ov.paused_routines.is_empty() { "stat-tile" } else { "stat-tile is-attention" },
                        r#type: "button",
                        onclick: move |_| session.write().open_section(Section::Workflows),
                        span { class: "stat-label", "Paused routines" }
                        strong { class: "stat-value", "{ov.paused_routines.len()}" }
                        span { class: "stat-hint",
                            if ov.paused_routines.is_empty() {
                                "Schedules healthy"
                            } else {
                                "Reset & resume in Workflows"
                            }
                        }
                    }
                    button {
                        class: if ov.pending_skill_proposals == 0 { "stat-tile" } else { "stat-tile is-attention" },
                        r#type: "button",
                        onclick: move |_| session.write().open_settings_section(SettingsSection::Tools),
                        span { class: "stat-label", "Proposed skills" }
                        strong { class: "stat-value", "{ov.pending_skill_proposals}" }
                        span { class: "stat-hint", "Review in Settings \u{2192} Tools" }
                    }
                    button {
                        class: "stat-tile",
                        r#type: "button",
                        onclick: move |_| session.write().open_settings_section(SettingsSection::Safety),
                        span { class: "stat-label", "Action boundaries" }
                        strong { class: "stat-value", "{ov.active_boundaries}" }
                        span { class: "stat-hint", "{ov.boundary_hits} blocked/gated hits" }
                    }
                    button {
                        class: "stat-tile",
                        r#type: "button",
                        onclick: move |_| session.write().open_settings_section(SettingsSection::Tools),
                        span { class: "stat-label", "Custom tools" }
                        strong { class: "stat-value", "{ov.custom_tools_enabled}" }
                        span { class: "stat-hint",
                            if ov.python_ready { "Python ready" } else { "Python idle" }
                        }
                    }
                    button {
                        class: if ov.pending_memory_reviews == 0 { "stat-tile" } else { "stat-tile is-attention" },
                        r#type: "button",
                        onclick: move |_| session.write().open_section(Section::Memory),
                        span { class: "stat-label", "Memory reviews" }
                        strong { class: "stat-value", "{ov.pending_memory_reviews}" }
                        span { class: "stat-hint",
                            if ov.pending_memory_reviews == 0 {
                                "Memory clean"
                            } else {
                                "Review in Memory"
                            }
                        }
                    }
                    button {
                        class: if ov.eval_failing_count == 0 { "stat-tile" } else { "stat-tile is-attention" },
                        r#type: "button",
                        onclick: move |_| session.write().open_settings_section(SettingsSection::Safety),
                        span { class: "stat-label", "Guardrail evals" }
                        strong { class: "stat-value", "{ov.eval_failing_count}" }
                        span { class: "stat-hint",
                            if ov.eval_failing_count == 0 {
                                "No failing evals"
                            } else {
                                "Check Safety evals"
                            }
                        }
                    }
                }
            }

            div { class: "home-grid",
                section { class: "card home-card",
                    div { class: "card-head",
                        h2 { "Pending Approvals" }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: move |_| session.write().open_settings_section(SettingsSection::Safety),
                            "Manage all"
                        }
                    }
                    if approvals.is_empty() {
                        p { class: "muted", "No actions are waiting for your approval right now." }
                    } else {
                        div { class: "home-list",
                            for appr in approvals.iter().take(4) {
                                {
                                    let aid_allow = appr.id.clone();
                                    let aid_deny = appr.id.clone();
                                    let (headline, _) = crate::ui_cards::split_approval_summary(&appr.summary);
                                    let headline = headline.to_owned();
                                    rsx! {
                                        div { class: "home-row", key: "{appr.id}",
                                            div { class: "home-row-copy",
                                                strong { "{appr.tool}" }
                                                p { class: "caption", "{headline}" }
                                            }
                                            div { class: "home-row-actions",
                                                button {
                                                    class: "btn primary sm",
                                                    r#type: "button",
                                                    onclick: move |_| session.write().decide(aid_allow.clone(), serabot_desktop::ApprovalDecision::Once),
                                                    "Allow"
                                                }
                                                button {
                                                    class: "btn ghost sm",
                                                    r#type: "button",
                                                    onclick: move |_| session.write().decide(aid_deny.clone(), serabot_desktop::ApprovalDecision::Deny),
                                                    "Deny"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                section { class: "card home-card",
                    div { class: "card-head",
                        h2 { "Recent Conversations" }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: move |_| session.write().open_section(Section::Chat),
                            "All chats"
                        }
                    }
                    if conversations.is_empty() {
                        p { class: "muted", "Start a new chat to get going." }
                    } else {
                        div { class: "home-list",
                            for conv in conversations {
                                {
                                    let cid = conv.id.clone();
                                    let title = conv.display_title().to_owned();
                                    let preview = conv
                                        .last_message
                                        .as_ref()
                                        .map(|m| m.text.clone())
                                        .unwrap_or_default();
                                    rsx! {
                                        button {
                                            class: "home-row home-row-btn",
                                            key: "{cid}",
                                            r#type: "button",
                                            onclick: move |_| {
                                                let mut s = session.write();
                                                s.open_conversation(cid.clone());
                                                s.open_section(Section::Chat);
                                            },
                                            div { class: "home-row-copy",
                                                strong { "{title}" }
                                                if !preview.is_empty() {
                                                    p { class: "caption", "{preview}" }
                                                }
                                            }
                                            Icon { name: "chevron-right", size: 14 }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if usage_report.is_some() || !quotas.is_empty() {
                section { class: "card home-card home-snapshot-card",
                    div { class: "card-head",
                        h2 { "Usage & Plan Quota" }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: move |_| session.write().open_settings_section(SettingsSection::Usage),
                            "Full report"
                        }
                    }
                    if let Some(usage) = usage_report {
                        p { class: "caption",
                            "{crate::ui_usage::group_digits(usage.totals.calls)} calls \u{b7} {crate::ui_usage::group_digits(usage.totals.total_tokens)} tokens in the current window."
                        }
                    }
                    if !quotas.is_empty() {
                        div { class: "home-quota-list",
                            for item in quotas {
                                {
                                    let fill_cls = match item.tone {
                                        Tone::Danger => "meter-fill danger",
                                        Tone::Warn => "meter-fill warn",
                                        _ => "meter-fill",
                                    };
                                    rsx! {
                                        div {
                                            key: "{item.provider_label}/{item.account_label}/{item.detail}",
                                            class: "home-quota-row",
                                            div { class: "home-quota-meta",
                                                span { class: "home-quota-title", "{item.provider_label} \u{b7} {item.account_label}" }
                                                span { class: "caption", "{item.detail}" }
                                            }
                                            div { class: "meter",
                                                div { class: "{fill_cls}", style: "width: {item.percent_used}%;" }
                                            }
                                            if let Some(ref reset) = item.resets_at {
                                                span { class: "tiny muted", "Resets {reset}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
