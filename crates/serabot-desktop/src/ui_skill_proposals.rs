//! Settings > Tools > Proposed Skills (Teach-a-Task Learning Queue, v0.75.1).
//!
//! Bots call `skill_propose` to stage reusable SKILL.md drafts derived from
//! workflows in chat without touching live skills. Members review drafts here
//! and approve (promoting to `user_skills`) or dismiss them.

use dioxus::prelude::*;
use serabot_desktop::ApiClient;
use serabot_desktop::SkillProposalRecord;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;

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
        .name("serabot-proposals".into())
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
pub fn SkillProposalsCard(session: Signal<Session>) -> Element {
    let mut proposals = use_signal(Vec::<SkillProposalRecord>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut editing_id = use_signal(|| Option::<String>::None);
    let mut draft_desc = use_signal(String::new);
    let mut draft_body = use_signal(String::new);

    if !loaded() && !busy() && session.read().credentials.is_some() {
        loaded.set(true);
        busy.set(true);
        spawn(async move {
            let res = call(session, |creds| {
                client(&creds)?
                    .list_skill_proposals("pending")
                    .map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            match res {
                Ok(list) => {
                    proposals.set(list);
                    error_msg.set(None);
                }
                Err(err) => error_msg.set(Some(err)),
            }
        });
    }

    let items = proposals();

    rsx! {
        div { class: "card proposal-card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Proposed Skills (Learning Queue)" }
                    p { class: "settings-card-desc",
                        "Draft skills staged by bots via skill_propose. Drafts never run until you review and publish them."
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

            if items.is_empty() {
                p { class: "muted", "No pending skill proposals. Ask any bot to \"save this workflow as a skill\" after finishing a task." }
            } else {
                div { class: "proposal-list",
                    for prop in items {
                        {
                            let id_approve = prop.id.clone();
                            let id_reject = prop.id.clone();
                            let id_edit = prop.id.clone();
                            let init_desc = prop.description.clone();
                            let init_body = prop.body.clone();
                            let is_editing = editing_id().as_deref() == Some(prop.id.as_str());
                            let slug_label = prop.slug.clone();
                            rsx! {
                                div { class: "proposal-row", key: "{prop.id}",
                                    div { class: "proposal-head",
                                        div { class: "proposal-title",
                                            span { class: "chip accent mono", "{prop.slug}" }
                                            strong { "{prop.name}" }
                                            if let Some(bot) = prop.source_bot.as_deref().filter(|s| !s.is_empty()) {
                                                span { class: "chip muted", "from {bot}" }
                                            }
                                        }
                                        span { class: "tiny muted", "{prop.created_at}" }
                                    }
                                    p { class: "caption", "{prop.description}" }
                                    if !prop.rationale.trim().is_empty() {
                                        p { class: "tiny muted", "Why: {prop.rationale}" }
                                    }
                                    if is_editing {
                                        div { class: "proposal-edit-form",
                                            label { class: "field",
                                                span { class: "field-label", "Description" }
                                                input {
                                                    class: "input",
                                                    value: "{draft_desc}",
                                                    oninput: move |e| draft_desc.set(e.value()),
                                                }
                                            }
                                            label { class: "field",
                                                span { class: "field-label", "SKILL.md Instructions" }
                                                textarea {
                                                    class: "textarea mono",
                                                    rows: 8,
                                                    value: "{draft_body}",
                                                    oninput: move |e| draft_body.set(e.value()),
                                                }
                                            }
                                        }
                                    } else {
                                        details { class: "approval-payload-details",
                                            summary { "Preview proposed SKILL.md body" }
                                            pre { class: "mono proposal-body-preview", "{prop.body}" }
                                        }
                                    }
                                    div { class: "boundary-row-actions",
                                        button {
                                            class: "btn primary sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_approve.clone();
                                                let slug = slug_label.clone();
                                                let desc_override = if is_editing { Some(draft_desc()) } else { None };
                                                let body_override = if is_editing { Some(draft_body()) } else { None };
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let c = client(&creds)?;
                                                        c.approve_skill_proposal(
                                                            &id,
                                                            desc_override.as_deref(),
                                                            body_override.as_deref(),
                                                        )
                                                        .map_err(|e| e.to_string())?;
                                                        c.list_skill_proposals("pending").map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(next) => {
                                                            proposals.set(next);
                                                            editing_id.set(None);
                                                            error_msg.set(None);
                                                            notice.set(Some(format!("Published user skill '{slug}'.")));
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            if is_editing { "Save & Publish" } else { "Approve & Publish" }
                                        }
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                if is_editing {
                                                    editing_id.set(None);
                                                } else {
                                                    draft_desc.set(init_desc.clone());
                                                    draft_body.set(init_body.clone());
                                                    editing_id.set(Some(id_edit.clone()));
                                                }
                                            },
                                            if is_editing { "Cancel Edit" } else { "Edit" }
                                        }
                                        button {
                                            class: "btn ghost sm danger",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_reject.clone();
                                                let id_check = id.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let c = client(&creds)?;
                                                        c.reject_skill_proposal(&id).map_err(|e| e.to_string())?;
                                                        c.list_skill_proposals("pending").map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(next) => {
                                                            proposals.set(next);
                                                            if editing_id().as_deref() == Some(id_check.as_str()) {
                                                                editing_id.set(None);
                                                            }
                                                            error_msg.set(None);
                                                            notice.set(Some("Proposal dismissed.".into()));
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Dismiss"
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
