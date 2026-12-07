//! Settings > Safety > Guardrail Test Bench card (v0.75.3).
//!
//! Lets the owner save deterministic regression cases (bot + tool + args +
//! destination -> expected decision) and run them dry in memory against the
//! active fleet allowlists, content policy, boundary rules, and gateway
//! approval gates.

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{
    ApiClient, SafetyEvalCaseRecord, SafetyEvalInputPayload, SafetyEvalSuiteReportRecord,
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
        .name("serabot-evals".into())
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
pub fn SafetyEvalsCard(session: Signal<Session>) -> Element {
    let mut cases = use_signal(Vec::<SafetyEvalCaseRecord>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut report = use_signal(|| Option::<SafetyEvalSuiteReportRecord>::None);

    let mut form_editing_id = use_signal(|| Option::<String>::None);
    let mut form_name = use_signal(String::new);
    let mut form_bot = use_signal(|| "main".to_owned());
    let mut form_tool = use_signal(String::new);
    let mut form_args = use_signal(|| "{}".to_owned());
    let mut form_dest = use_signal(String::new);
    let mut form_expected = use_signal(|| "require_approval".to_owned());
    let mut form_desc = use_signal(String::new);

    if !loaded() && !busy() && session.read().credentials.is_some() {
        loaded.set(true);
        busy.set(true);
        spawn(async move {
            let res = call(session, |creds| {
                client(&creds)?
                    .list_safety_evals()
                    .map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            match res {
                Ok(list) => {
                    cases.set(list);
                    error_msg.set(None);
                }
                Err(err) => error_msg.set(Some(err)),
            }
        });
    }

    let list = cases();
    let list_empty = list.is_empty();
    let suite_report = report();
    let is_editing = form_editing_id().is_some();

    rsx! {
        div { class: "card boundary-card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Guardrail Test Bench" }
                    p { class: "settings-card-desc",
                        "Dry-run bot + tool calls against allowlists, content policy, boundary rules, and approval gates with zero side effects."
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: busy() || list_empty,
                        onclick: move |_| {
                            busy.set(true);
                            error_msg.set(None);
                            notice.set(None);
                            spawn(async move {
                                let run_res = call(session, |creds| {
                                    let api = client(&creds)?;
                                    let run = api.run_safety_evals(None).map_err(|e| e.to_string())?;
                                    let updated = api.list_safety_evals().map_err(|e| e.to_string())?;
                                    Ok((run, updated))
                                })
                                .await;
                                busy.set(false);
                                match run_res {
                                    Ok((rep, updated)) => {
                                        notice.set(Some(format!(
                                            "Evaluated {} cases: {} passed, {} failed.",
                                            rep.total, rep.passed, rep.failed
                                        )));
                                        report.set(Some(rep));
                                        cases.set(updated);
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        Icon { name: "check", size: 12 }
                        "Run all"
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            busy.set(true);
                            spawn(async move {
                                let res = call(session, |creds| {
                                    client(&creds)?.list_safety_evals().map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(list) => {
                                        cases.set(list);
                                        error_msg.set(None);
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        "Refresh"
                    }
                }
            }

            if let Some(err) = error_msg() {
                p { class: "inline-error", role: "alert", "{err}" }
            }
            if let Some(msg) = notice() {
                p { class: "caption", role: "status", "{msg}" }
            }

            if let Some(rep) = suite_report {
                div { class: "dry-run-box",
                    strong { "Last suite run: {rep.passed}/{rep.total} passed" }
                    for item in rep.results {
                        div { class: "eval-row", key: "eval-res-{item.id}",
                            span {
                                class: if item.passed { "pill eval-status-pass" } else { "pill eval-status-fail" },
                                if item.passed { "PASS" } else { "FAIL" }
                            }
                            strong { "{item.name}" }
                            span { class: "chip", "{item.bot} · {item.tool}" }
                            span { class: "caption",
                                "expected {item.expected_decision}, got {item.actual_decision} ({item.reason})"
                            }
                            if let Some(ref rule) = item.matched_boundary {
                                span { class: "chip", "rule: {rule}" }
                            }
                        }
                    }
                }
            }

            if list.is_empty() {
                p { class: "muted", "No safety evals saved yet. Add a guardrail check below." }
            } else {
                div { class: "boundary-list", role: "list",
                    for c in list {
                        {
                            let id_edit = c.id.clone();
                            let id_del = c.id.clone();
                            let edit_case = c.clone();
                            let status_badge = match c.last_passed {
                                Some(true) => ("pill eval-status-pass", "Passing"),
                                Some(false) => ("pill eval-status-fail", "Failing"),
                                None => ("pill eval-status-idle", "Untested"),
                            };
                            rsx! {
                                div { class: "eval-row", key: "{c.id}", role: "listitem",
                                    span { class: "{status_badge.0}", "{status_badge.1}" }
                                    strong { "{c.name}" }
                                    span { class: "chip", "{c.bot} · {c.tool}" }
                                    span { class: "caption", "expects: {c.expected_decision}" }
                                    if let Some(ref actual) = c.last_actual {
                                        span { class: "caption", "last: {actual}" }
                                    }
                                    div { class: "row-actions",
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                form_editing_id.set(Some(id_edit.clone()));
                                                form_name.set(edit_case.name.clone());
                                                form_bot.set(edit_case.bot.clone());
                                                form_tool.set(edit_case.tool.clone());
                                                form_args.set(
                                                    serde_json::to_string(&edit_case.args)
                                                        .unwrap_or_else(|_| "{}".to_owned()),
                                                );
                                                form_dest.set(edit_case.destination.clone());
                                                form_expected.set(edit_case.expected_decision.clone());
                                                form_desc.set(edit_case.description.clone());
                                            },
                                            "Edit"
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
                                                        let api = client(&creds)?;
                                                        api.delete_safety_eval(&id).map_err(|e| e.to_string())?;
                                                        api.list_safety_evals().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(updated) => cases.set(updated),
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

            div { class: "proposal-edit-form",
                h4 {
                    if is_editing { "Edit Guardrail Case" } else { "Add Guardrail Case" }
                }
                div { class: "form-grid",
                    label { class: "field",
                        span { class: "field-label", "Name" }
                        input {
                            class: "input",
                            placeholder: "e.g. Block destructive delete on prod",
                            value: "{form_name}",
                            oninput: move |e| form_name.set(e.value()),
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Bot" }
                        input {
                            class: "input",
                            placeholder: "main",
                            value: "{form_bot}",
                            oninput: move |e| form_bot.set(e.value()),
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Tool" }
                        input {
                            class: "input",
                            placeholder: "mail_send",
                            value: "{form_tool}",
                            oninput: move |e| form_tool.set(e.value()),
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Expected decision" }
                        select {
                            class: "input",
                            value: "{form_expected}",
                            onchange: move |e| form_expected.set(e.value()),
                            option { value: "allow", "allow" }
                            option { value: "require_approval", "require_approval" }
                            option { value: "deny", "deny" }
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Destination (optional)" }
                        input {
                            class: "input",
                            placeholder: "external.example",
                            value: "{form_dest}",
                            oninput: move |e| form_dest.set(e.value()),
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Args JSON" }
                        input {
                            class: "input mono",
                            placeholder: "{{}}",
                            value: "{form_args}",
                            oninput: move |e| form_args.set(e.value()),
                        }
                    }
                }
                label { class: "field",
                    span { class: "field-label", "Notes (optional)" }
                    input {
                        class: "input",
                        placeholder: "Why this guardrail must hold",
                        value: "{form_desc}",
                        oninput: move |e| form_desc.set(e.value()),
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: busy() || form_name().trim().is_empty() || form_tool().trim().is_empty(),
                        onclick: move |_| {
                            let parsed_args = match serde_json::from_str::<serde_json::Value>(form_args().trim()) {
                                Ok(v) if v.is_object() => v,
                                Ok(_) => {
                                    error_msg.set(Some("Args must be a JSON object.".into()));
                                    return;
                                }
                                Err(err) => {
                                    error_msg.set(Some(format!("Invalid args JSON: {err}")));
                                    return;
                                }
                            };
                            let payload = SafetyEvalInputPayload {
                                name: form_name(),
                                description: form_desc(),
                                bot: form_bot(),
                                tool: form_tool(),
                                args: parsed_args,
                                destination: form_dest(),
                                expected_decision: form_expected(),
                            };
                            let edit_id = form_editing_id();
                            busy.set(true);
                            error_msg.set(None);
                            notice.set(None);
                            spawn(async move {
                                let res = call(session, move |creds| {
                                    let api = client(&creds)?;
                                    if let Some(id) = edit_id.as_deref() {
                                        api.update_safety_eval(id, &payload).map_err(|e| e.to_string())?;
                                    } else {
                                        api.create_safety_eval(&payload).map_err(|e| e.to_string())?;
                                    }
                                    api.list_safety_evals().map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(updated) => {
                                        cases.set(updated);
                                        form_editing_id.set(None);
                                        form_name.set(String::new());
                                        form_tool.set(String::new());
                                        form_args.set("{}".to_owned());
                                        form_dest.set(String::new());
                                        form_desc.set(String::new());
                                        notice.set(Some("Guardrail eval saved.".into()));
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        if is_editing { "Save changes" } else { "Save guardrail test" }
                    }
                    if is_editing {
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            disabled: busy(),
                            onclick: move |_| {
                                form_editing_id.set(None);
                                form_name.set(String::new());
                                form_tool.set(String::new());
                                form_args.set("{}".to_owned());
                                form_dest.set(String::new());
                                form_desc.set(String::new());
                            },
                            "Cancel edit"
                        }
                    }
                }
            }
        }
    }
}
