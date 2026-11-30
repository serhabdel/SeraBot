//! Multi-User Circle Admin (Members & Invites + Standing Grants) and
//! Security Audit Log views (v0.74.43).

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::{AdminGrant, AuditEntry, CircleUser};

use crate::ui::Icon;

fn api_client(s: &Session) -> Option<serabot_desktop::ApiClient> {
    let creds = s.credentials.as_ref()?;
    serabot_desktop::ApiClient::new(creds.endpoint.clone(), creds.token.clone()).ok()
}

#[component]
pub fn MembersView(session: Signal<Session>) -> Element {
    let mut users = use_signal(Vec::<CircleUser>::new);
    let mut grants = use_signal(Vec::<AdminGrant>::new);
    let mut invite_token = use_signal(|| None::<String>);
    let mut error_msg = use_signal(|| None::<String>);
    let mut loading = use_signal(|| false);
    let mut loaded = use_signal(|| false);

    if !loaded()
        && !loading()
        && let Some(c) = api_client(&session.read())
    {
        loaded.set(true);
        loading.set(true);
        spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let u = c.list_users()?;
                let g = c.list_admin_grants().unwrap_or_default();
                Ok::<_, serabot_desktop::ApiError>((u, g))
            })
            .await;
            loading.set(false);
            match res {
                Ok(Ok((u, g))) => {
                    users.set(u);
                    grants.set(g);
                    error_msg.set(None);
                }
                Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                Err(e) => error_msg.set(Some(e.to_string())),
            }
        });
    }

    rsx! {
        div { class: "settings-stack",
            div { class: "card",
                div { class: "card-head",
                    div {
                        h3 { "Circle Members" }
                        p { class: "caption", "Invite trusted people and manage access." }
                    }
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        onclick: move |_| {
                            let Some(c) = api_client(&session.read()) else { return; };
                            spawn(async move {
                                match tokio::task::spawn_blocking(move || c.create_invite()).await {
                                    Ok(Ok(inv)) => {
                                        invite_token.set(Some(inv.token));
                                        error_msg.set(None);
                                    }
                                    Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                                    Err(e) => error_msg.set(Some(e.to_string())),
                                }
                            });
                        },
                        Icon { name: "plus", size: 14 }
                        "Create invite"
                    }
                }
                if let Some(err) = error_msg() {
                    p { class: "inline-error", "{err}" }
                }
                if let Some(tok) = invite_token() {
                    div { class: "banner info",
                        strong { "Invite token: " }
                        code { "{tok}" }
                    }
                }
                if loading() && users().is_empty() {
                    p { class: "muted", "Loading members…" }
                } else {
                    div { class: "member-list",
                        for u in users() {
                            {
                                let uid = u.id.clone();
                                let is_active = u.status == "active";
                                let label = u.display_name.clone().or(u.email.clone()).unwrap_or_else(|| u.id.clone());
                                rsx! {
                                    div { class: "member-row", key: "{uid}",
                                        div { class: "member-copy",
                                            strong { "{label}" }
                                            span { class: "caption", "{u.role} · {u.status}" }
                                        }
                                        if u.role != "admin" {
                                            button {
                                                class: if is_active { "btn ghost sm" } else { "btn primary sm" },
                                                r#type: "button",
                                                onclick: move |_| {
                                                    let Some(c) = api_client(&session.read()) else { return; };
                                                    let uid = uid.clone();
                                                    spawn(async move {
                                                        let res = tokio::task::spawn_blocking(move || {
                                                            if is_active {
                                                                c.disable_user(&uid)?;
                                                            } else {
                                                                c.enable_user(&uid)?;
                                                            }
                                                            c.list_users()
                                                        })
                                                        .await;
                                                        if let Ok(Ok(list)) = res {
                                                            users.set(list);
                                                        }
                                                    });
                                                },
                                                if is_active { "Disable" } else { "Enable" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            div { class: "card",
                div { class: "card-head",
                    h3 { "Standing Grants (Admin)" }
                    p { class: "caption", "Pre-approved tool permissions across the circle." }
                }
                if grants().is_empty() {
                    p { class: "muted", "No standing grants are active." }
                } else {
                    div { class: "member-list",
                        for g in grants() {
                            {
                                let gid = g.id.clone();
                                let dest = g.destination.clone().unwrap_or_else(|| "any".into());
                                rsx! {
                                    div { class: "member-row", key: "{gid}",
                                        div { class: "member-copy",
                                            strong { "{g.tool}" }
                                            span { class: "caption", "User {g.user_id} · {dest}" }
                                        }
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            onclick: move |_| {
                                                let Some(c) = api_client(&session.read()) else { return; };
                                                let gid = gid.clone();
                                                spawn(async move {
                                                    let res = tokio::task::spawn_blocking(move || {
                                                        c.revoke_admin_grant(&gid)?;
                                                        c.list_admin_grants()
                                                    })
                                                    .await;
                                                    if let Ok(Ok(list)) = res {
                                                        grants.set(list);
                                                    }
                                                });
                                            },
                                            "Revoke"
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

#[component]
pub fn AuditView(session: Signal<Session>) -> Element {
    let mut entries = use_signal(Vec::<AuditEntry>::new);
    let mut filter = use_signal(String::new);
    let mut error_msg = use_signal(|| None::<String>);
    let mut loading = use_signal(|| false);
    let mut loaded = use_signal(|| false);

    let client = api_client(&session.read());
    if !loaded()
        && !loading()
        && let Some(c) = client
    {
        loaded.set(true);
        loading.set(true);
        spawn(async move {
            let res = tokio::task::spawn_blocking(move || c.list_audit(100)).await;
            loading.set(false);
            match res {
                Ok(Ok(list)) => {
                    entries.set(list);
                    error_msg.set(None);
                }
                Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                Err(e) => error_msg.set(Some(e.to_string())),
            }
        });
    }

    let needle = filter().trim().to_lowercase();
    let filtered: Vec<AuditEntry> = entries()
        .into_iter()
        .filter(|e| {
            needle.is_empty()
                || e.event.to_lowercase().contains(&needle)
                || e.tool
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&needle)
                || e.user_id.to_lowercase().contains(&needle)
        })
        .collect();

    rsx! {
        div { class: "card",
            div { class: "card-head",
                div {
                    h3 { "Security Audit Log" }
                    p { class: "caption", "Latest 100 audited actions across the server." }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: move |_| loaded.set(false),
                    Icon { name: "refresh", size: 14 }
                    "Refresh"
                }
            }
            input {
                class: "input",
                r#type: "search",
                placeholder: "Filter by event, tool, or user…",
                value: "{filter}",
                oninput: move |e| filter.set(e.value()),
            }
            if let Some(err) = error_msg() {
                p { class: "inline-error", "{err}" }
            }
            if loading() && filtered.is_empty() {
                p { class: "muted", "Loading audit trail…" }
            } else if filtered.is_empty() {
                p { class: "muted", "No audit records match." }
            } else {
                div { class: "audit-list",
                    for row in filtered {
                        div { class: "audit-row", key: "{row.id}",
                            strong { "{row.event}" }
                            if let Some(tool) = row.tool {
                                span { class: "chip", "{tool}" }
                            }
                            span { class: "caption", "{row.user_id} · {row.created_at}" }
                        }
                    }
                }
            }
        }
    }
}
