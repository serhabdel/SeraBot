//! Settings > Safety > Action Boundary Rules panel (v0.75.1).
//!
//! Displays the acting user's deny-before-allow boundary rules, lets members
//! dry-run a proposed rule against recent audit/action history before saving,
//! and supports enable/disable toggles and deletion.

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{
    ApiClient, BoundaryDryRunReport, BoundaryRuleRecord, BoundaryRuleSaveBody,
    GovernanceApplyReport, GovernanceProfileRecord,
};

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

// Settings > Safety > Governance Profiles panel (0.75.6, Pillar 3).
//
// Lists saved governance profiles, exports the current governance state as
// TOML, imports TOML documents, and applies profiles with a dry-run diff
// preview before persisting. Uses the shared `call`/`client` helpers above.

#[component]
pub fn GovernanceProfilesCard(session: Signal<Session>) -> Element {
    let mut profiles = use_signal(Vec::<GovernanceProfileRecord>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut preview = use_signal(|| Option::<(String, GovernanceApplyReport)>::None);
    let mut exported_toml = use_signal(|| Option::<String>::None);

    let mut form_name = use_signal(String::new);
    let mut form_description = use_signal(String::new);
    let mut import_toml = use_signal(String::new);
    let mut import_name = use_signal(String::new);

    if !loaded() && !busy() && session.read().credentials.is_some() {
        loaded.set(true);
        busy.set(true);
        spawn(async move {
            let res = call(session, |creds| {
                client(&creds)?
                    .list_governance_profiles()
                    .map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            match res {
                Ok(list) => {
                    profiles.set(list);
                    error_msg.set(None);
                }
                Err(err) => error_msg.set(Some(err)),
            }
        });
    }

    let list = profiles();
    let preview_data = preview();

    rsx! {
        div { class: "card boundary-card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Governance Profiles" }
                    p { class: "settings-card-desc",
                        "Save your governance posture (boundary rules, safety evals, bot tool configs, turn limits) as a portable TOML profile. Share repeatable team templates across invited members."
                    }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: busy(),
                    onclick: move |_| {
                        loaded.set(false);
                        notice.set(None);
                        preview.set(None);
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

            // -- export current state ------------------------------------------
            div { class: "settings-card-foot",
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: busy(),
                    onclick: move |_| {
                        busy.set(true);
                        spawn(async move {
                            let res = call(session, |creds| {
                                client(&creds)?
                                    .export_current_governance()
                                    .map_err(|e| e.to_string())
                            })
                            .await;
                            busy.set(false);
                            match res {
                                Ok(result) => {
                                    exported_toml.set(Some(result.toml));
                                    error_msg.set(None);
                                    notice.set(Some("Current governance state exported as TOML below.".into()));
                                }
                                Err(err) => error_msg.set(Some(err)),
                            }
                        });
                    },
                    "Export current as TOML"
                }
            }

            if let Some(toml) = exported_toml() {
                div { class: "dry-run-box",
                    p { class: "dry-run-summary", "Exported TOML:" }
                    textarea {
                        class: "input mono",
                        readonly: true,
                        rows: 8,
                        value: "{toml}",
                    }
                }
            }

            // -- saved profiles list ---------------------------------------------
            if list.is_empty() {
                p { class: "muted", "No governance profiles saved yet." }
            } else {
                div { class: "boundary-list",
                    for profile in list {
                        {
                            let id_preview = profile.id.clone();
                            let id_apply = profile.id.clone();
                            let id_delete = profile.id.clone();
                            let id_export = profile.id.clone();
                            let name = profile.name.clone();
                            let name_for_delete = profile.name.clone();
                            rsx! {
                                div { class: "boundary-row", key: "{profile.id}",
                                    div { class: "boundary-row-main",
                                        div { class: "boundary-row-head",
                                            strong { "{profile.name}" }
                                            span { class: "chip muted",
                                                "{profile.summary.boundary_rules} rules · {profile.summary.safety_eval_cases} evals · {profile.summary.bot_configs} bots"
                                            }
                                            if profile.summary.turn_limits {
                                                span { class: "chip muted", "turn limits" }
                                            }
                                        }
                                        if !profile.description.trim().is_empty() {
                                            p { class: "caption", "{profile.description}" }
                                        }
                                    }
                                    div { class: "boundary-row-actions",
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_export.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        client(&creds)?
                                                            .export_governance_profile(&id)
                                                            .map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(toml) => {
                                                            exported_toml.set(Some(toml));
                                                            error_msg.set(None);
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Export"
                                        }
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_preview.clone();
                                                let id_call = id.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        client(&creds)?
                                                            .apply_governance_profile(&id_call, true)
                                                            .map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(rep) => {
                                                            preview.set(Some((id.clone(), rep)));
                                                            error_msg.set(None);
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Preview"
                                        }
                                        button {
                                            class: "btn primary sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_apply.clone();
                                                let name = name.clone();
                                                busy.set(true);
                                                preview.set(None);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        client(&creds)?
                                                            .apply_governance_profile(&id, false)
                                                            .map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(rep) => {
                                                            error_msg.set(None);
                                                            notice.set(Some(format!(
                                                                "Profile '{name}' applied: {} changes, {} skipped.",
                                                                rep.applied, rep.skipped
                                                            )));
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Apply"
                                        }
                                        button {
                                            class: "btn danger sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_delete.clone();
                                                let name = name_for_delete.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let c = client(&creds)?;
                                                        c.delete_governance_profile(&id).map_err(|e| e.to_string())?;
                                                        c.list_governance_profiles().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(next) => {
                                                            profiles.set(next);
                                                            error_msg.set(None);
                                                            notice.set(Some(format!("Profile '{name}' deleted.")));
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

            // -- dry-run diff preview -----------------------------------------------
            if let Some((profile_id, rep)) = preview_data {
                div { class: "dry-run-box", role: "region", "aria-label": "Apply dry-run preview",
                    p { class: "dry-run-summary",
                        "Dry-run preview: "
                        strong { "{rep.applied} would apply, {rep.skipped} skipped." }
                    }
                    if !rep.changes.is_empty() {
                        div { class: "dry-run-matches",
                            for change in rep.changes.iter().take(20) {
                                div { class: "dry-run-item",
                                    span {
                                        class: if change.change == "create" { "chip accent" }
                                            else if change.change == "update" { "chip warn" }
                                            else { "chip muted" },
                                        "{change.change}"
                                    }
                                    span { class: "chip mono", "{change.section}" }
                                    span { class: "caption", "{change.key} — {change.detail}" }
                                }
                            }
                        }
                    }
                    div { class: "settings-card-foot",
                        button {
                            class: "btn primary sm",
                            r#type: "button",
                            disabled: busy(),
                            onclick: move |_| {
                                let id = profile_id.clone();
                                busy.set(true);
                                preview.set(None);
                                spawn(async move {
                                    let res = call(session, move |creds| {
                                        client(&creds)?
                                            .apply_governance_profile(&id, false)
                                            .map_err(|e| e.to_string())
                                    })
                                    .await;
                                    busy.set(false);
                                    match res {
                                        Ok(rep) => {
                                            error_msg.set(None);
                                            notice.set(Some(format!(
                                                "Profile applied: {} changes, {} skipped.",
                                                rep.applied, rep.skipped
                                            )));
                                        }
                                        Err(err) => error_msg.set(Some(err)),
                                    }
                                });
                            },
                            "Apply for real"
                        }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: move |_| preview.set(None),
                            "Dismiss"
                        }
                    }
                }
            }

            // -- create from current state -------------------------------------------
            div { class: "boundary-form",
                h4 { class: "section-title", "Save current state as profile" }
                div { class: "settings-grid-2",
                    div { class: "field",
                        label { class: "field-label", "Profile name" }
                        input {
                            class: "input",
                            r#type: "text",
                            placeholder: "e.g. Team standard",
                            value: "{form_name}",
                            oninput: move |e| form_name.set(e.value()),
                        }
                    }
                    div { class: "field",
                        label { class: "field-label", "Description (optional)" }
                        input {
                            class: "input",
                            r#type: "text",
                            placeholder: "Short rationale",
                            value: "{form_description}",
                            oninput: move |e| form_description.set(e.value()),
                        }
                    }
                }
                div { class: "settings-card-foot",
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            let name = form_name();
                            let desc = form_description();
                            busy.set(true);
                            spawn(async move {
                                let res = call(session, move |creds| {
                                    let c = client(&creds)?;
                                    c.create_governance_profile_from_current(&name, &desc)
                                        .map_err(|e| e.to_string())?;
                                    c.list_governance_profiles().map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(next) => {
                                        profiles.set(next);
                                        form_name.set(String::new());
                                        form_description.set(String::new());
                                        error_msg.set(None);
                                        notice.set(Some("Profile saved from current governance state.".into()));
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        "Save current as profile"
                    }
                }
            }

            // -- import TOML -----------------------------------------------------------
            div { class: "boundary-form",
                h4 { class: "section-title", "Import TOML profile" }
                div { class: "field",
                    label { class: "field-label", "TOML document" }
                    textarea {
                        class: "input mono",
                        rows: 6,
                        placeholder: "Paste a governance profile TOML document here...",
                        value: "{import_toml}",
                        oninput: move |e| import_toml.set(e.value()),
                    }
                }
                div { class: "field",
                    label { class: "field-label", "Profile name" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "e.g. Imported template",
                        value: "{import_name}",
                        oninput: move |e| import_name.set(e.value()),
                    }
                }
                div { class: "settings-card-foot",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            let toml = import_toml();
                            let name = import_name();
                            busy.set(true);
                            spawn(async move {
                                let res = call(session, move |creds| {
                                    let c = client(&creds)?;
                                    c.import_governance_profile(&name, "", &toml)
                                        .map_err(|e| e.to_string())?;
                                    c.list_governance_profiles().map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(next) => {
                                        profiles.set(next);
                                        import_toml.set(String::new());
                                        import_name.set(String::new());
                                        error_msg.set(None);
                                        notice.set(Some("TOML profile imported.".into()));
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        "Import TOML"
                    }
                }
            }
        }
    }
}
