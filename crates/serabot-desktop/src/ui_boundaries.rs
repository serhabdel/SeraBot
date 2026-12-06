//! Settings > Safety > Action Boundary Rules panel (v0.75.1).
//!
//! Displays the acting user's deny-before-allow boundary rules, lets members
//! dry-run a proposed rule against recent audit/action history before saving,
//! and supports enable/disable toggles and deletion.

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{ApiClient, BoundaryDryRunReport, BoundaryRuleRecord, BoundaryRuleSaveBody};

use crate::ui::Icon;

async fn call<T, F>(session: Signal<Session>, job: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(std::sync::Arc<Credentials>) -> Result<T, String> + Send + 'static,
{
    let creds = session.read().credentials.clone();
    let Some(creds) = creds else {
        return Err("Not signed in.".into());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    if let Err(err) = std::thread::Builder::new()
        .name("serabot-boundaries".into())
        .spawn(move || {
            let _ = tx.send(job(creds));
        })
    {
        return Err(format!("Could not start request thread: {err}"));
    }
    rx.await
        .map_err(|_| "Request thread exited unexpectedly.".to_owned())?
}

fn client(creds: &Credentials) -> Result<ApiClient, String> {
    ApiClient::new(creds.endpoint.clone(), creds.token.clone()).map_err(|e| e.to_string())
}

#[component]
pub fn BoundaryRulesCard(session: Signal<Session>) -> Element {
    let mut rules = use_signal(Vec::<BoundaryRuleRecord>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut dry_run = use_signal(|| Option::<BoundaryDryRunReport>::None);

    let mut form_name = use_signal(String::new);
    let mut form_action = use_signal(|| "deny".to_owned());
    let mut form_bot = use_signal(|| "*".to_owned());
    let mut form_tool = use_signal(|| "*".to_owned());
    let mut form_host = use_signal(String::new);
    let mut form_arg = use_signal(String::new);
    let mut form_desc = use_signal(String::new);

    if !loaded() && !busy() && session.read().credentials.is_some() {
        loaded.set(true);
        busy.set(true);
        spawn(async move {
            let res = call(session, |creds| {
                client(&creds)?.list_boundaries().map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            match res {
                Ok(list) => {
                    rules.set(list);
                    error_msg.set(None);
                }
                Err(err) => error_msg.set(Some(err)),
            }
        });
    }

    let build_body = move || BoundaryRuleSaveBody {
        name: form_name(),
        description: form_desc(),
        enabled: true,
        bot_pattern: form_bot(),
        tool_pattern: form_tool(),
        arg_contains: form_arg(),
        host_pattern: form_host(),
        action: form_action(),
    };

    let list = rules();
    let report = dry_run();

    rsx! {
        div { class: "card boundary-card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Action Boundaries" }
                    p { class: "settings-card-desc",
                        "Named deny-before-allow rules evaluated before every tool call — overriding YOLO and standing grants. Dry-run rules against past history before enforcing them."
                    }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: busy(),
                    onclick: move |_| {
                        loaded.set(false);
                        notice.set(None);
                    },
                    Icon { name: "refresh", size: 14 }
                    " Refresh"
                }
            }

            if let Some(err) = error_msg() {
                div { class: "banner err", role: "alert", span { "{err}" } }
            } else if let Some(msg) = notice() {
                div { class: "settings-notice-ok", role: "status", "{msg}" }
            }

            if list.is_empty() {
                p { class: "muted", "No boundary rules saved yet. Add one below to block specific tools, hosts, or arguments." }
            } else {
                div { class: "boundary-list",
                    for rule in list {
                        {
                            let id_toggle = rule.id.clone();
                            let id_del = rule.id.clone();
                            let is_deny = rule.action == "deny";
                            let rule_for_toggle = rule.clone();
                            let hit_label = if rule.hit_count == 1 {
                                "1 hit".to_owned()
                            } else {
                                format!("{} hits", rule.hit_count)
                            };
                            rsx! {
                                div { class: "boundary-row", key: "{rule.id}",
                                    div { class: "boundary-row-main",
                                        div { class: "boundary-row-head",
                                            span {
                                                class: if is_deny { "chip err" } else { "chip warn" },
                                                if is_deny { "Deny" } else { "Require approval" }
                                            }
                                            strong { "{rule.name}" }
                                            if !rule.enabled {
                                                span { class: "chip muted", "Paused" }
                                            }
                                            span { class: "chip muted", "{hit_label}" }
                                        }
                                        if !rule.description.trim().is_empty() {
                                            p { class: "caption", "{rule.description}" }
                                        }
                                        div { class: "chips",
                                            span { class: "chip mono", "bot: {rule.bot_pattern}" }
                                            span { class: "chip mono", "tool: {rule.tool_pattern}" }
                                            if !rule.host_pattern.is_empty() {
                                                span { class: "chip mono", "host: {rule.host_pattern}" }
                                            }
                                            if !rule.arg_contains.is_empty() {
                                                span { class: "chip mono", "arg ~ {rule.arg_contains}" }
                                            }
                                        }
                                    }
                                    div { class: "boundary-row-actions",
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let body = BoundaryRuleSaveBody {
                                                    name: rule_for_toggle.name.clone(),
                                                    description: rule_for_toggle.description.clone(),
                                                    enabled: !rule_for_toggle.enabled,
                                                    bot_pattern: rule_for_toggle.bot_pattern.clone(),
                                                    tool_pattern: rule_for_toggle.tool_pattern.clone(),
                                                    arg_contains: rule_for_toggle.arg_contains.clone(),
                                                    host_pattern: rule_for_toggle.host_pattern.clone(),
                                                    action: rule_for_toggle.action.clone(),
                                                };
                                                let id = id_toggle.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let c = client(&creds)?;
                                                        c.update_boundary(&id, &body).map_err(|e| e.to_string())?;
                                                        c.list_boundaries().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(next) => {
                                                            rules.set(next);
                                                            error_msg.set(None);
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            if rule.enabled { "Pause" } else { "Enable" }
                                        }
                                        button {
                                            class: "btn danger sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_del.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let c = client(&creds)?;
                                                        c.delete_boundary(&id).map_err(|e| e.to_string())?;
                                                        c.list_boundaries().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(next) => {
                                                            rules.set(next);
                                                            error_msg.set(None);
                                                            notice.set(Some("Boundary rule removed.".into()));
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Delete"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            div { class: "boundary-form",
                h4 { class: "section-title", "New boundary rule" }
                div { class: "settings-grid-2",
                    div { class: "field",
                        label { class: "field-label", "Rule name" }
                        input {
                            class: "input",
                            r#type: "text",
                            placeholder: "e.g. Never email competitor.com",
                            value: "{form_name}",
                            oninput: move |e| form_name.set(e.value()),
                        }
                    }
                    div { class: "field",
                        label { class: "field-label", "Action when matched" }
                        select {
                            class: "select",
                            value: "{form_action}",
                            onchange: move |e| form_action.set(e.value()),
                            option { value: "deny", "Deny (always block, beats YOLO)" }
                            option { value: "require_approval", "Require explicit approval" }
                        }
                    }
                    div { class: "field",
                        label { class: "field-label", "Bot pattern (glob)" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            placeholder: "* or mail or researcher",
                            value: "{form_bot}",
                            oninput: move |e| form_bot.set(e.value()),
                        }
                    }
                    div { class: "field",
                        label { class: "field-label", "Tool pattern (glob)" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            placeholder: "* or mail_* or browser_*",
                            value: "{form_tool}",
                            oninput: move |e| form_tool.set(e.value()),
                        }
                    }
                    div { class: "field",
                        label { class: "field-label", "Host or email domain glob (optional)" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            placeholder: "e.g. *competitor.com",
                            value: "{form_host}",
                            oninput: move |e| form_host.set(e.value()),
                        }
                    }
                    div { class: "field",
                        label { class: "field-label", "Argument contains text (optional)" }
                        input {
                            class: "input",
                            r#type: "text",
                            placeholder: "e.g. confidential",
                            value: "{form_arg}",
                            oninput: move |e| form_arg.set(e.value()),
                        }
                    }
                }
                div { class: "field",
                    label { class: "field-label", "Why (optional note)" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "Short rationale shown on your safety list",
                        value: "{form_desc}",
                        oninput: move |e| form_desc.set(e.value()),
                    }
                }
                div { class: "settings-card-foot",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            let body = build_body();
                            busy.set(true);
                            notice.set(None);
                            spawn(async move {
                                let res = call(session, move |creds| {
                                    client(&creds)?
                                        .dry_run_boundary(&body, 250)
                                        .map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(rep) => {
                                        dry_run.set(Some(rep));
                                        error_msg.set(None);
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        "Dry-run against past activity"
                    }
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            let body = build_body();
                            busy.set(true);
                            dry_run.set(None);
                            spawn(async move {
                                let res = call(session, move |creds| {
                                    let c = client(&creds)?;
                                    c.create_boundary(&body).map_err(|e| e.to_string())?;
                                    c.list_boundaries().map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(next) => {
                                        rules.set(next);
                                        form_name.set(String::new());
                                        form_host.set(String::new());
                                        form_arg.set(String::new());
                                        form_desc.set(String::new());
                                        error_msg.set(None);
                                        notice.set(Some("Boundary rule saved and enforced immediately.".into()));
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        "Save boundary rule"
                    }
                }
            }

            if let Some(rep) = report {
                div { class: "dry-run-box", role: "region", "aria-label": "Dry-run simulation result",
                    p { class: "dry-run-summary",
                        "Dry-run checked {rep.scanned} recent audited tool events: "
                        strong { "{rep.matched_count} would match." }
                    }
                    if !rep.matches.is_empty() {
                        div { class: "dry-run-matches",
                            for m in rep.matches.into_iter().take(10) {
                                div { class: "dry-run-item", key: "{m.audit_id}",
                                    span { class: "chip accent", "{m.tool}" }
                                    span { class: "chip muted", "bot: {m.bot}" }
                                    if let Some(dest) = m.destination {
                                        span { class: "chip mono", "{dest}" }
                                    }
                                    span { class: "caption", "{m.at} · {m.preview}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
