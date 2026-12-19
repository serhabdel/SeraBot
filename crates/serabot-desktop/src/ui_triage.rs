//! Triage lane card (Pillar 3, 0.75.4).
//!
//! Shows the unified cross-channel triage feed (Mail + WhatsApp + Telegram)
//! sorted by urgency, with per-item Snooze/Archive actions and the active
//! wait-for-reply trackers. The lane never sends anything — every outbound
//! effect still routes through gateway approvals on the server.

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{ApiClient, TriageFeedRecord, WaitReplyTrackerRecord};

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
        .name("serabot-triage".into())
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

fn urgency_badge(urgency: &str) -> (&'static str, &'static str) {
    match urgency {
        "critical" => ("Critical", "background:#f8d7da;color:#842029;"),
        "elevated" => ("Elevated", "background:#fff3cd;color:#664d03;"),
        _ => ("Standard", "background:#e7f1ff;color:#084298;"),
    }
}

fn channel_label(channel: &str) -> &str {
    match channel {
        "mail" => "Mail",
        "whatsapp" => "WhatsApp",
        "telegram" => "Telegram",
        other => other,
    }
}

#[component]
pub fn TriageCard(session: Signal<Session>) -> Element {
    let mut feed = use_signal(|| Option::<TriageFeedRecord>::None);
    let mut trackers = use_signal(Vec::<WaitReplyTrackerRecord>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);

    if !loaded() && !busy() && session.read().credentials.is_some() {
        loaded.set(true);
        busy.set(true);
        spawn(async move {
            let res = call(session, |creds| {
                let api = client(&creds)?;
                let feed = api.list_triage().map_err(|e| e.to_string())?;
                let trackers = api.list_triage_trackers().map_err(|e| e.to_string())?;
                Ok((feed, trackers))
            })
            .await;
            busy.set(false);
            match res {
                Ok((f, t)) => {
                    feed.set(Some(f));
                    trackers.set(t);
                    error_msg.set(None);
                }
                Err(err) => error_msg.set(Some(err)),
            }
        });
    }

    let current = feed();
    let tracker_list = trackers();
    let counts = current.as_ref().map(|f| f.counts.clone());
    let items = current
        .as_ref()
        .map(|f| f.items.clone())
        .unwrap_or_default();

    rsx! {
        div { class: "card boundary-card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Unified Triage" }
                    p { class: "settings-card-desc",
                        "One calm lane across Mail, WhatsApp and Telegram, sorted by urgency. "
                        "Nothing sends from here — replies still need your approval."
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| {
                            busy.set(true);
                            spawn(async move {
                                let res = call(session, |creds| {
                                    let api = client(&creds)?;
                                    let feed = api.list_triage().map_err(|e| e.to_string())?;
                                    let trackers = api.list_triage_trackers().map_err(|e| e.to_string())?;
                                    Ok((feed, trackers))
                                })
                                .await;
                                busy.set(false);
                                match res {
                                    Ok((f, t)) => {
                                        feed.set(Some(f));
                                        trackers.set(t);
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

            if let Some(c) = counts {
                div { class: "row-actions",
                    span { class: "pill", style: "background:#f8d7da;color:#842029;", "Critical: {c.critical}" }
                    span { class: "pill", style: "background:#fff3cd;color:#664d03;", "Elevated: {c.elevated}" }
                    span { class: "pill", style: "background:#e7f1ff;color:#084298;", "Standard: {c.standard}" }
                }
            }

            if let Some(err) = error_msg() {
                p { class: "inline-error", role: "alert", "{err}" }
            }
            if let Some(msg) = notice() {
                p { class: "caption", role: "status", "{msg}" }
            }

            if items.is_empty() {
                p { class: "muted", "Inbox zero — nothing needs triage right now." }
            } else {
                div { class: "boundary-list", role: "list",
                    for item in items {
                        {
                            let id_snooze = item.id.clone();
                            let id_archive = item.id.clone();
                            let (urg_label, urg_style) = urgency_badge(&item.urgency);
                            let chan = channel_label(&item.channel).to_owned();
                            rsx! {
                                div { class: "eval-row", key: "{item.id}", role: "listitem",
                                    span { class: "pill", style: "{urg_style}", "{urg_label}" }
                                    span { class: "chip", "{chan}" }
                                    strong { "{item.subject}" }
                                    span { class: "caption", "{item.snippet}" }
                                    span { class: "chip", "{item.source_id}" }
                                    div { class: "row-actions",
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_snooze.clone();
                                                busy.set(true);
                                                notice.set(None);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let api = client(&creds)?;
                                                        api.snooze_triage_item(&id, 3600).map_err(|e| e.to_string())?;
                                                        api.list_triage().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(f) => {
                                                            feed.set(Some(f));
                                                            notice.set(Some("Snoozed for 1h.".into()));
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Snooze 1h"
                                        }
                                        button {
                                            class: "btn danger sm",
                                            r#type: "button",
                                            disabled: busy(),
                                            onclick: move |_| {
                                                let id = id_archive.clone();
                                                busy.set(true);
                                                notice.set(None);
                                                spawn(async move {
                                                    let res = call(session, move |creds| {
                                                        let api = client(&creds)?;
                                                        api.archive_triage_item(&id).map_err(|e| e.to_string())?;
                                                        api.list_triage().map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    busy.set(false);
                                                    match res {
                                                        Ok(f) => {
                                                            feed.set(Some(f));
                                                            notice.set(Some("Archived.".into()));
                                                        }
                                                        Err(err) => error_msg.set(Some(err)),
                                                    }
                                                });
                                            },
                                            "Archive"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !tracker_list.is_empty() {
                div { class: "dry-run-box",
                    strong { "Wait-for-reply trackers" }
                    for t in tracker_list {
                        div { class: "eval-row", key: "tracker-{t.id}",
                            span { class: "chip", "{channel_label(&t.channel)}" }
                            span { class: "caption", "watching {t.source_id}" }
                            span { class: "pill eval-status-idle", "{t.status}" }
                            span { class: "caption", "due {t.due_at}" }
                        }
                    }
                }
            }
        }
    }
}
