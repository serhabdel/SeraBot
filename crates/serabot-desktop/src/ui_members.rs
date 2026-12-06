//! Multi-User Circle Admin (Invitations, Members & Shared Provider Grants)
//! and Security Audit Log views (v0.74.43, upgraded v0.74.47).

use std::collections::HashMap;

use dioxus::prelude::*;
use serabot_desktop::session::Session;
use serabot_desktop::{AdminGrant, AuditEntry, CircleUser, InvitesDirectory};

use crate::ui::Icon;

fn api_client(s: &Session) -> Option<serabot_desktop::ApiClient> {
    let creds = s.credentials.as_ref()?;
    serabot_desktop::ApiClient::new(creds.endpoint.clone(), creds.token.clone()).ok()
}

fn copy_to_clipboard(text: &str) {
    if let Ok(json_text) = serde_json::to_string(text) {
        let _ = dioxus::document::eval(&format!(
            "(() => {{ try {{ navigator.clipboard?.writeText({json_text}); }} catch (_) {{}} }})();"
        ));
    }
}

fn short_date(raw: &str) -> String {
    raw.get(..10).unwrap_or(raw).to_owned()
}

#[component]
pub fn MembersView(session: Signal<Session>) -> Element {
    let mut users = use_signal(Vec::<CircleUser>::new);
    let mut grants = use_signal(Vec::<AdminGrant>::new);
    let mut invites_dir = use_signal(InvitesDirectory::default);
    let mut invite_code = use_signal(|| None::<String>);
    let mut invite_copied = use_signal(|| false);
    let mut invite_label = use_signal(String::new);
    let mut invite_uses = use_signal(|| 1u32);
    let mut invite_hours = use_signal(|| 168u32);
    let mut minting = use_signal(|| false);
    let mut grant_grantee = use_signal(String::new);
    let mut grant_provider = use_signal(String::new);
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
                let inv = c.list_invites().unwrap_or_default();
                let g = c.list_admin_grants().unwrap_or_default();
                Ok::<_, serabot_desktop::ApiError>((u, inv, g))
            })
            .await;
            loading.set(false);
            match res {
                Ok(Ok((u, inv, g))) => {
                    users.set(u);
                    invites_dir.set(inv);
                    grants.set(g);
                    error_msg.set(None);
                }
                Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                Err(e) => error_msg.set(Some(e.to_string())),
            }
        });
    }

    let endpoint = session
        .read()
        .credentials
        .as_ref()
        .map(|c| c.endpoint.to_string())
        .unwrap_or_default();
    let provider_ids: Vec<String> = session
        .read()
        .state
        .providers
        .iter()
        .map(|p| p.id.clone())
        .collect();
    let user_names: HashMap<String, String> = users()
        .iter()
        .map(|u| {
            let label = u
                .display_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(u.email.as_deref().filter(|s| !s.trim().is_empty()))
                .unwrap_or(&u.id)
                .to_owned();
            (u.id.clone(), label)
        })
        .collect();
    let member_choices: Vec<(String, String)> = users()
        .iter()
        .filter(|u| u.role != "admin")
        .map(|u| {
            let label = user_names
                .get(&u.id)
                .cloned()
                .unwrap_or_else(|| u.id.clone());
            (u.id.clone(), label)
        })
        .collect();
    let dir = invites_dir();
    let active_grants: Vec<AdminGrant> = grants().into_iter().filter(|g| g.active).collect();

    rsx! {
        div { class: "settings-stack",
            if let Some(err) = error_msg() {
                div { class: "banner err", role: "alert", span { "{err}" } }
            }

            div { class: "card",
                div { class: "settings-card-head",
                    div { class: "settings-card-head-copy",
                        h3 { class: "card-title", "Invitations" }
                        p { class: "settings-card-desc", "Mint one-time or bounded invite codes for new circle members." }
                    }
                    div { class: "settings-card-head-actions",
                        if dir.max_users > 0 {
                            span { class: "chip muted", "{dir.user_count} / {dir.max_users} members" }
                        }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            disabled: loading(),
                            onclick: move |_| loaded.set(false),
                            Icon { name: "refresh", size: 14 }
                            "Refresh"
                        }
                    }
                }

                if loaded() && !loading() && !dir.auth_enabled {
                    div { class: "banner info",
                        "OIDC sign-in is currently disabled on this server ([auth] enabled = false). Enable [auth] to mint and redeem member invitations."
                    }
                }

                div { class: "invite-form",
                    input {
                        class: "input invite-label-input",
                        r#type: "text",
                        maxlength: 120,
                        placeholder: "Note or invitee name (optional)",
                        "aria-label": "Invite note",
                        value: "{invite_label}",
                        oninput: move |e| invite_label.set(e.value()),
                    }
                    select {
                        class: "select invite-select",
                        "aria-label": "Invite uses",
                        value: "{invite_uses}",
                        onchange: move |e| {
                            if let Ok(v) = e.value().parse::<u32>() {
                                invite_uses.set(v);
                            }
                        },
                        option { value: "1", "1 use" }
                        option { value: "2", "2 uses" }
                        option { value: "5", "5 uses" }
                        option { value: "10", "10 uses" }
                    }
                    select {
                        class: "select invite-select",
                        "aria-label": "Invite expiry",
                        value: "{invite_hours}",
                        onchange: move |e| {
                            if let Ok(v) = e.value().parse::<u32>() {
                                invite_hours.set(v);
                            }
                        },
                        option { value: "24", "24 hours" }
                        option { value: "72", "3 days" }
                        option { value: "168", "7 days" }
                        option { value: "720", "30 days" }
                    }
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: minting(),
                        onclick: move |_| {
                            let Some(c) = api_client(&session.read()) else { return; };
                            let uses = invite_uses();
                            let hours = Some(invite_hours());
                            let label = invite_label();
                            minting.set(true);
                            invite_copied.set(false);
                            spawn(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    let reply = c.create_invite(uses, hours, Some(&label))?;
                                    let dir = c.list_invites().ok();
                                    Ok::<_, serabot_desktop::ApiError>((reply, dir))
                                })
                                .await;
                                minting.set(false);
                                match res {
                                    Ok(Ok((reply, maybe_dir))) => {
                                        invite_code.set(Some(reply.code));
                                        invite_label.set(String::new());
                                        if let Some(next_dir) = maybe_dir {
                                            invites_dir.set(next_dir);
                                        }
                                        error_msg.set(None);
                                    }
                                    Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                                    Err(e) => error_msg.set(Some(e.to_string())),
                                }
                            });
                        },
                        Icon { name: "plus", size: 14 }
                        if minting() { "Creating\u{2026}" } else { "Create invite" }
                    }
                }

                if let Some(code) = invite_code() {
                    div { class: "invite-code-box", role: "status",
                        div { class: "invite-code-head",
                            strong { "New invite code (shown once — copy now)" }
                            div { class: "invite-code-actions",
                                button {
                                    class: "btn primary sm",
                                    r#type: "button",
                                    onclick: {
                                        let code = code.clone();
                                        move |_| {
                                            copy_to_clipboard(&code);
                                            invite_copied.set(true);
                                        }
                                    },
                                    if invite_copied() { "Copied!" } else { "Copy code" }
                                }
                                if !endpoint.is_empty() {
                                    button {
                                        class: "btn ghost sm",
                                        r#type: "button",
                                        onclick: {
                                            let code = code.clone();
                                            let ep = endpoint.clone();
                                            move |_| {
                                                let guide = format!(
                                                    "SeraBot server: {ep}\nInvite code: {code}\nChoose \"I have an invite code\" when signing in."
                                                );
                                                copy_to_clipboard(&guide);
                                                invite_copied.set(true);
                                            }
                                        },
                                        "Copy instructions"
                                    }
                                }
                                button {
                                    class: "icon-btn sm",
                                    r#type: "button",
                                    title: "Dismiss",
                                    "aria-label": "Dismiss invite code",
                                    onclick: move |_| invite_code.set(None),
                                    Icon { name: "x", size: 13 }
                                }
                            }
                        }
                        code { class: "invite-code-value", "{code}" }
                    }
                }

                if loading() && dir.invites.is_empty() {
                    p { class: "muted", "Loading invitations\u{2026}" }
                } else if dir.invites.is_empty() {
                    p { class: "muted", "No invitations have been created yet." }
                } else {
                    div { class: "member-list",
                        for inv in dir.invites {
                            {
                                let iid = inv.id.clone();
                                let title = if inv.label.trim().is_empty() {
                                    format!("Invite {}", inv.id.get(..8).unwrap_or(&inv.id))
                                } else {
                                    inv.label.clone()
                                };
                                let is_active = inv.status == "active";
                                let chip_cls = match inv.status.as_str() {
                                    "active" => "chip ok",
                                    "revoked" => "chip err",
                                    "expired" | "exhausted" => "chip warn",
                                    _ => "chip muted",
                                };
                                let status_label = match inv.status.as_str() {
                                    "active" => "Active",
                                    "revoked" => "Revoked",
                                    "expired" => "Expired",
                                    "exhausted" => "Used up",
                                    other => other,
                                };
                                let exp = short_date(&inv.expires_at);
                                rsx! {
                                    div { class: "member-row", key: "{iid}",
                                        div { class: "member-copy",
                                            div { class: "member-title-row",
                                                strong { "{title}" }
                                                span { class: "{chip_cls}", "{status_label}" }
                                            }
                                            span { class: "caption",
                                                "{inv.uses_left}/{inv.uses_total} uses left · expires {exp}"
                                            }
                                        }
                                        if is_active {
                                            button {
                                                class: "btn ghost sm danger",
                                                r#type: "button",
                                                onclick: move |_| {
                                                    let Some(c) = api_client(&session.read()) else { return; };
                                                    let iid = iid.clone();
                                                    spawn(async move {
                                                        let res = tokio::task::spawn_blocking(move || {
                                                            c.revoke_invite(&iid)?;
                                                            c.list_invites()
                                                        })
                                                        .await;
                                                        match res {
                                                            Ok(Ok(next)) => {
                                                                invites_dir.set(next);
                                                                error_msg.set(None);
                                                            }
                                                            Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                                                            Err(e) => error_msg.set(Some(e.to_string())),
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

            div { class: "card",
                div { class: "settings-card-head",
                    div { class: "settings-card-head-copy",
                        h3 { class: "card-title", "Circle Members" }
                        p { class: "settings-card-desc", "Review active members and enable or disable account access." }
                    }
                }
                if loading() && users().is_empty() {
                    p { class: "muted", "Loading members\u{2026}" }
                } else if users().is_empty() {
                    p { class: "muted", "No members found." }
                } else {
                    div { class: "member-list",
                        for u in users() {
                            {
                                let uid = u.id.clone();
                                let is_active = u.status == "active";
                                let label = u
                                    .display_name
                                    .clone()
                                    .filter(|s| !s.trim().is_empty())
                                    .or_else(|| u.email.clone().filter(|s| !s.trim().is_empty()))
                                    .unwrap_or_else(|| u.id.clone());
                                let email_part = u
                                    .email
                                    .as_deref()
                                    .filter(|s| !s.trim().is_empty() && *s != label)
                                    .map(|e| format!("{e} · "))
                                    .unwrap_or_default();
                                let joined = short_date(&u.created_at);
                                rsx! {
                                    div { class: "member-row", key: "{uid}",
                                        div { class: "member-copy",
                                            div { class: "member-title-row",
                                                strong { "{label}" }
                                                span {
                                                    class: if u.role == "admin" { "chip" } else { "chip muted" },
                                                    "{u.role}"
                                                }
                                                span {
                                                    class: if is_active { "chip ok" } else { "chip warn" },
                                                    "{u.status}"
                                                }
                                            }
                                            span { class: "caption", "{email_part}joined {joined}" }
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
                                                        match res {
                                                            Ok(Ok(list)) => {
                                                                users.set(list);
                                                                error_msg.set(None);
                                                            }
                                                            Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                                                            Err(e) => error_msg.set(Some(e.to_string())),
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
                div { class: "settings-card-head",
                    div { class: "settings-card-head-copy",
                        h3 { class: "card-title", "Shared AI Provider Grants" }
                        p { class: "settings-card-desc", "Let a member run models using one of your configured providers without seeing its key." }
                    }
                }
                if !member_choices.is_empty() && !provider_ids.is_empty() {
                    div { class: "invite-form",
                        select {
                            class: "select",
                            "aria-label": "Member to grant",
                            value: "{grant_grantee}",
                            onchange: move |e| grant_grantee.set(e.value()),
                            option { value: "", "Choose member\u{2026}" }
                            for (mid, mlabel) in member_choices {
                                option { key: "{mid}", value: "{mid}", "{mlabel}" }
                            }
                        }
                        select {
                            class: "select",
                            "aria-label": "Provider to share",
                            value: "{grant_provider}",
                            onchange: move |e| grant_provider.set(e.value()),
                            option { value: "", "Choose provider\u{2026}" }
                            for pid in provider_ids {
                                option { key: "{pid}", value: "{pid}", "{pid}" }
                            }
                        }
                        button {
                            class: "btn primary sm",
                            r#type: "button",
                            disabled: grant_grantee().is_empty() || grant_provider().is_empty(),
                            onclick: move |_| {
                                let Some(c) = api_client(&session.read()) else { return; };
                                let grantee = grant_grantee();
                                let provider = grant_provider();
                                spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        c.create_admin_grant(&grantee, &provider)?;
                                        c.list_admin_grants()
                                    })
                                    .await;
                                    match res {
                                        Ok(Ok(list)) => {
                                            grants.set(list);
                                            error_msg.set(None);
                                        }
                                        Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                                        Err(e) => error_msg.set(Some(e.to_string())),
                                    }
                                });
                            },
                            "Grant access"
                        }
                    }
                }
                if active_grants.is_empty() {
                    p { class: "muted", "No shared provider grants are active." }
                } else {
                    div { class: "member-list",
                        for g in active_grants {
                            {
                                let grantee = g.grantee.clone();
                                let provider = g.provider.clone();
                                let who = user_names
                                    .get(&grantee)
                                    .cloned()
                                    .unwrap_or_else(|| grantee.clone());
                                let since = short_date(&g.created_at);
                                rsx! {
                                    div { class: "member-row", key: "{grantee}:{provider}",
                                        div { class: "member-copy",
                                            div { class: "member-title-row",
                                                strong { "{who}" }
                                                span { class: "chip", "{provider}" }
                                            }
                                            span { class: "caption", "Shared since {since}" }
                                        }
                                        button {
                                            class: "btn ghost sm danger",
                                            r#type: "button",
                                            onclick: move |_| {
                                                let Some(c) = api_client(&session.read()) else { return; };
                                                let grantee = grantee.clone();
                                                let provider = provider.clone();
                                                spawn(async move {
                                                    let res = tokio::task::spawn_blocking(move || {
                                                        c.revoke_admin_grant(&grantee, &provider)?;
                                                        c.list_admin_grants()
                                                    })
                                                    .await;
                                                    match res {
                                                        Ok(Ok(list)) => {
                                                            grants.set(list);
                                                            error_msg.set(None);
                                                        }
                                                        Ok(Err(e)) => error_msg.set(Some(e.to_string())),
                                                        Err(e) => error_msg.set(Some(e.to_string())),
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

#[cfg(windows)]
fn save_csv_file_dialog(bytes: Vec<u8>) -> Result<Option<String>, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_file_name("serabot-audit.csv")
        .add_filter("CSV", &["csv"])
        .save_file()
    else {
        return Ok(None);
    };
    std::fs::write(&path, bytes).map_err(|e| format!("Failed writing CSV: {e}"))?;
    Ok(Some(path.display().to_string()))
}

#[cfg(not(windows))]
fn save_csv_file_dialog(bytes: Vec<u8>) -> Result<Option<String>, String> {
    let _ = bytes;
    Err("File save dialog is available on Windows desktop builds; use GET /v1/audit/export.csv via API on other platforms.".into())
}

#[component]
pub fn AuditView(session: Signal<Session>) -> Element {
    let mut entries = use_signal(Vec::<AuditEntry>::new);
    let mut filter = use_signal(String::new);
    let mut event_prefix = use_signal(String::new);
    let mut error_msg = use_signal(|| None::<String>);
    let mut export_notice = use_signal(|| None::<String>);
    let mut loading = use_signal(|| false);
    let mut exporting = use_signal(|| false);
    let mut loaded = use_signal(|| false);

    let client = api_client(&session.read());
    if !loaded()
        && !loading()
        && let Some(c) = client
    {
        loaded.set(true);
        loading.set(true);
        let ev = event_prefix();
        let q = filter();
        let params = serabot_desktop::AuditQueryParams {
            limit: Some(150),
            event: (!ev.is_empty()).then_some(ev),
            q: (!q.trim().is_empty()).then_some(q),
            tool: None,
        };
        spawn(async move {
            let res = tokio::task::spawn_blocking(move || c.list_audit_filtered(&params)).await;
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

    let active_cat = event_prefix();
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
                || e.actor.to_lowercase().contains(&needle)
        })
        .collect();

    const CATEGORIES: &[(&str, &str)] = &[
        ("", "All"),
        ("approval.*", "Approvals"),
        ("boundary.*", "Boundaries"),
        ("routine.*", "Routines"),
        ("skill.*", "Skills"),
        ("tool.*", "Tools"),
    ];

    rsx! {
        div { class: "card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Security Audit Log" }
                    p { class: "settings-card-desc", "Filterable audited events across the server with CSV export." }
                }
                div { class: "settings-card-head-actions",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: exporting(),
                        onclick: move |_| {
                            let Some(c) = api_client(&session.read()) else { return; };
                            let ev = event_prefix();
                            let q = filter();
                            let params = serabot_desktop::AuditQueryParams {
                                limit: Some(2000),
                                event: (!ev.is_empty()).then_some(ev),
                                q: (!q.trim().is_empty()).then_some(q),
                                tool: None,
                            };
                            exporting.set(true);
                            export_notice.set(None);
                            spawn(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    let bytes = c.export_audit_csv(&params).map_err(|e| e.to_string())?;
                                    save_csv_file_dialog(bytes)
                                })
                                .await;
                                exporting.set(false);
                                match res {
                                    Ok(Ok(Some(path))) => {
                                        error_msg.set(None);
                                        export_notice.set(Some(format!("Exported audit CSV to {path}.")));
                                    }
                                    Ok(Ok(None)) => {}
                                    Ok(Err(err)) => error_msg.set(Some(err)),
                                    Err(err) => error_msg.set(Some(err.to_string())),
                                }
                            });
                        },
                        Icon { name: "download", size: 14 }
                        if exporting() { " Exporting\u{2026}" } else { " Export CSV" }
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        onclick: move |_| loaded.set(false),
                        Icon { name: "refresh", size: 14 }
                        " Refresh"
                    }
                }
            }
            div { class: "audit-filter-bar", role: "group", "aria-label": "Audit category filters",
                for (prefix, label) in CATEGORIES {
                    {
                        let p = (*prefix).to_owned();
                        let active = active_cat == p;
                        rsx! {
                            button {
                                key: "{prefix}",
                                r#type: "button",
                                class: if active { "btn sm wf-btn-active" } else { "btn ghost sm" },
                                onclick: move |_| {
                                    event_prefix.set(p.clone());
                                    loaded.set(false);
                                },
                                "{label}"
                            }
                        }
                    }
                }
            }
            input {
                class: "input",
                r#type: "search",
                placeholder: "Filter by event, tool, user, or details (press Enter to search server)\u{2026}",
                value: "{filter}",
                oninput: move |e| filter.set(e.value()),
                onkeydown: move |e: KeyboardEvent| {
                    if e.key() == Key::Enter {
                        loaded.set(false);
                    }
                },
            }
            if let Some(err) = error_msg() {
                p { class: "inline-error", "{err}" }
            } else if let Some(msg) = export_notice() {
                p { class: "settings-notice-ok", role: "status", "{msg}" }
            }
            if loading() && filtered.is_empty() {
                p { class: "muted", "Loading audit trail\u{2026}" }
            } else if filtered.is_empty() {
                p { class: "muted", "No audit records match." }
            } else {
                div { class: "audit-list",
                    for row in filtered {
                        div { class: "audit-row", key: "{row.id}",
                            div { class: "audit-row-main",
                                strong { "{row.event}" }
                                if let Some(tool) = row.tool {
                                    span { class: "chip", "{tool}" }
                                }
                            }
                            span { class: "caption", "{row.actor} · {row.at}" }
                        }
                    }
                }
            }
        }
    }
}
