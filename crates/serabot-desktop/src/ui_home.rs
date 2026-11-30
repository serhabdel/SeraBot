//! Home / Today Command Center (v0.74.43).
//!
//! Pinned at the top of the nav rail while Chat remains the default launch
//! destination. Surfaces pending approvals, active runs, unread mail,
//! recent chats, and quick-launch actions in one calm overview.

use dioxus::prelude::*;
use serabot_desktop::session::{Section, Session, SettingsSection};

use crate::ui::Icon;

#[component]
pub fn HomeView(session: Signal<Session>) -> Element {
    let mut session = session;
    let (
        display_name,
        approvals,
        active_runs,
        conversations,
        mail_unread,
        open_tasks,
        usage_report,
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
        )
    };

    rsx! {
        div { class: "page home-page",
            header { class: "page-head",
                div { class: "page-head-copy",
                    h1 { "Today — {display_name}" }
                    p { class: "caption", "Everything waiting for you across chats, approvals, mail, and tasks." }
                }
                div { class: "page-head-actions",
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

            div { class: "home-stats-grid",
                button {
                    class: "stat-tile",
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
                                    rsx! {
                                        div { class: "home-row", key: "{appr.id}",
                                            div { class: "home-row-copy",
                                                strong { "{appr.tool}" }
                                                p { class: "caption", "{appr.summary}" }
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

            if let Some(usage) = usage_report {
                section { class: "card home-card",
                    div { class: "card-head",
                        h2 { "Usage Snapshot" }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: move |_| session.write().open_settings_section(SettingsSection::Usage),
                            "Full report"
                        }
                    }
                    p { class: "caption",
                        "{usage.totals.calls} calls · {usage.totals.total_tokens} tokens in the current window."
                    }
                }
            }
        }
    }
}
