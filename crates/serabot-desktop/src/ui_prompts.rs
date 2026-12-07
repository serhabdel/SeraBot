//! Settings > Tools > Slash Prompt Templates card (v0.75.3).
//!
//! Manages reusable `/slash` prompt templates backed by `/v1/prompts` and
//! `/v1/prompts/{slash}`.

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{ApiClient, PromptTemplate};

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
        .name("serabot-prompts".into())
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
pub fn PromptTemplatesCard(session: Signal<Session>) -> Element {
    let mut templates = use_signal(Vec::<PromptTemplate>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);

    let mut form_slash = use_signal(String::new);
    let mut form_title = use_signal(String::new);
    let mut form_bot = use_signal(String::new);
    let mut form_body = use_signal(String::new);

    if !loaded() && !busy() && session.read().credentials.is_some() {
        loaded.set(true);
        busy.set(true);
        spawn(async move {
            let res = call(session, |creds| {
                client(&creds)?.list_prompts().map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            match res {
                Ok(list) => {
                    templates.set(list);
                    error_msg.set(None);
                }
                Err(err) => error_msg.set(Some(err)),
            }
        });
    }

    let list = templates();

    rsx! {
        div { class: "card boundary-card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Prompt Library" }
                    p { class: "settings-card-desc",
                        "Manage reusable /slash prompt templates available across your chats."
                    }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: busy(),
                    onclick: move |_| {
                        busy.set(true);
                        spawn(async move {
                            let res = call(session, |creds| {
                                client(&creds)?.list_prompts().map_err(|e| e.to_string())
                            })
                            .await;
                            busy.set(false);
                            match res {
                                Ok(list) => {
                                    templates.set(list);
                                    error_msg.set(None);
                                }
                                Err(err) => error_msg.set(Some(err)),
                            }
                        });
                    },
                    "Refresh"
                }
            }

            if let Some(err) = error_msg() {
                p { class: "inline-error", role: "alert", "{err}" }
            }
            if let Some(msg) = notice() {
                p { class: "caption", role: "status", "{msg}" }
            }

            if list.is_empty() {
                p { class: "muted", "No saved /slash prompt templates yet." }
            } else {
                div { class: "boundary-list", role: "list",
                    for tpl in list {
                        {
                            let slash_edit = tpl.slash.clone();
                            let slash_del = tpl.slash.clone();
                            let edit_tpl = tpl.clone();
                            rsx! {
                                div { class: "prompt-row", key: "{tpl.slash}", role: "listitem",
                                    span { class: "chip mono", "/{tpl.slash}" }
                                    strong { "{tpl.title}" }
                                    if let Some(ref bot) = tpl.bot_name {
                                        if !bot.trim().is_empty() {
                                            span { class: "chip", "@{bot}" }
                                        }
                                    }
                                    span { class: "caption", "{tpl.body}" }
                                    div { class: "row-actions",
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                form_slash.set(slash_edit.clone());
                                                form_title.set(edit_tpl.title.clone());
                                                form_bot.set(edit_tpl.bot_name.clone().unwrap_or_default());
                                                form_body.set(edit_tpl.body.clone());
                                            },
                                            "Edit"
                                        }
                                        button {
                                            class: "btn danger sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let slash = slash_del.clone();
                                                busy.set(true);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let api = client(&creds)?;
                                                        api.delete_prompt(&slash).map_err(|e| e.to_string())?;
                                                        api.list_prompts().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(updated) => templates.set(updated),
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
                h4 { "Save Prompt Template" }
                div { class: "form-grid",
                    label { class: "field",
                        span { class: "field-label", "Slash command" }
                        input {
                            class: "input mono",
                            placeholder: "weekly-brief",
                            value: "{form_slash}",
                            oninput: move |e| form_slash.set(e.value()),
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Title" }
                        input {
                            class: "input",
                            placeholder: "Weekly Executive Brief",
                            value: "{form_title}",
                            oninput: move |e| form_title.set(e.value()),
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Preferred bot (optional)" }
                        input {
                            class: "input",
                            placeholder: "analyst",
                            value: "{form_bot}",
                            oninput: move |e| form_bot.set(e.value()),
                        }
                    }
                }
                label { class: "field",
                    span { class: "field-label", "Prompt body" }
                    textarea {
                        class: "input",
                        rows: 3,
                        placeholder: "Summarize key updates cleanly.",
                        value: "{form_body}",
                        oninput: move |e| form_body.set(e.value()),
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: busy() || form_slash().trim().is_empty() || form_title().trim().is_empty() || form_body().trim().is_empty(),
                        onclick: move |_| {
                            let slash = form_slash().trim().trim_start_matches('/').to_owned();
                            let title = form_title().trim().to_owned();
                            let body = form_body().trim().to_owned();
                            let bot = {
                                let b = form_bot().trim().to_owned();
                                (!b.is_empty()).then_some(b)
                            };
                            busy.set(true);
                            error_msg.set(None);
                            notice.set(None);
                            spawn(async move {
                                let res = call(session, move |creds| {
                                    let api = client(&creds)?;
                                    api.upsert_prompt(&slash, &title, &body, bot.as_deref())
                                        .map_err(|e| e.to_string())?;
                                    api.list_prompts().map_err(|e| e.to_string())
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok(updated) => {
                                        templates.set(updated);
                                        form_slash.set(String::new());
                                        form_title.set(String::new());
                                        form_bot.set(String::new());
                                        form_body.set(String::new());
                                        notice.set(Some("Prompt template saved.".into()));
                                    }
                                    Err(err) => error_msg.set(Some(err)),
                                }
                            });
                        },
                        "Save template"
                    }
                }
            }
        }
    }
}
