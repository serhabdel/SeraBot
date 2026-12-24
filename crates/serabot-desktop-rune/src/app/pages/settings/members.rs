//! Members (admin): invitations, circle members, shared provider access; and
//! the audit log.

use std::path::PathBuf;

use rune::{El, FileDialogOptions, TextEdit, Tx, col, row, text};
use rune_kit::{ButtonVariant, Kit};

use serabot_desktop::{AuditEntry, AuditQueryParams, CircleUser, InviteEntry};

use super::ui::{self, Tone};
use super::{Confirm, watch};
use crate::app::App;

const USES: [u32; 4] = [1, 2, 5, 10];
const HOURS: [(u32, &str); 4] = [
    (24, "1 day"),
    (72, "3 days"),
    (168, "7 days"),
    (720, "30 days"),
];
const CATEGORIES: [(&str, &str); 6] = [
    ("", "All"),
    ("approval.*", "Approvals"),
    ("boundary.*", "Boundaries"),
    ("routine.*", "Routines"),
    ("skill.*", "Skills"),
    ("tool.*", "Tools"),
];

#[derive(Default)]
pub struct Forms {
    label: TextEdit,
    uses: usize,
    /// Index into [`HOURS`]; unset means 3 days.
    expiry: Option<usize>,
    grantee: Option<String>,
    provider: TextEdit,
    category: usize,
    search: TextEdit,
}

fn fetch_members(
    api: &serabot_desktop::ApiClient,
) -> Result<
    (
        Vec<CircleUser>,
        serabot_desktop::InvitesDirectory,
        Vec<serabot_desktop::AdminGrant>,
    ),
    String,
> {
    Ok((
        api.list_users().map_err(|e| e.to_string())?,
        api.list_invites().map_err(|e| e.to_string())?,
        api.list_admin_grants().map_err(|e| e.to_string())?,
    ))
}

/// Runs one change, then reads the three lists again.
fn change(
    app: &mut App,
    failed: &'static str,
    done: &'static str,
    act: impl FnOnce(&serabot_desktop::ApiClient) -> Result<(), String> + Send + 'static,
) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "members",
        failed,
        move |api, _| {
            act(api)?;
            fetch_members(api)
        },
        move |data, (users, invites, grants)| {
            data.users = Some(users);
            data.invites = Some(invites);
            data.provider_grants = Some(grants);
            if !done.is_empty() {
                data.wrote("members", done);
            }
        },
    );
}

pub fn load_members(app: &mut App) {
    change(app, "Could not load members.", "", |_| Ok(()));
}

pub fn revoke_invite(app: &mut App, id: String) {
    change(
        app,
        "Could not revoke the invite.",
        "Invite revoked.",
        move |api| api.revoke_invite(&id).map_err(|e| e.to_string()),
    );
}

pub fn set_member(app: &mut App, id: String, enable: bool) {
    let done = if enable {
        "Member enabled."
    } else {
        "Member disabled."
    };
    change(app, "Could not change the member.", done, move |api| {
        if enable {
            api.enable_user(&id)
        } else {
            api.disable_user(&id)
        }
        .map_err(|e| e.to_string())
    });
}

pub fn revoke_grant(app: &mut App, grantee: String, provider: String) {
    change(
        app,
        "Could not revoke access.",
        "Access revoked.",
        move |api| {
            api.revoke_admin_grant(&grantee, &provider)
                .map_err(|e| e.to_string())
        },
    );
}

fn create_invite(app: &mut App) {
    let forms = &app.ui.settings.members;
    let label: String = forms.label.text.trim().chars().take(120).collect();
    let uses = USES[forms.uses.min(USES.len() - 1)];
    let hours = HOURS[forms.expiry.unwrap_or(1).min(HOURS.len() - 1)].0;
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "members",
        "Could not create the invite.",
        move |api, _| {
            let reply = api
                .create_invite(uses, Some(hours), (!label.is_empty()).then_some(&label))
                .map_err(|e| e.to_string())?;
            // The code is shown once: keep it even if the reload fails.
            Ok((reply.code, fetch_members(api).ok()))
        },
        |data, (code, lists)| {
            data.invite_code = Some(code);
            if let Some((users, invites, grants)) = lists {
                data.users = Some(users);
                data.invites = Some(invites);
                data.provider_grants = Some(grants);
            }
            data.wrote("members", "Invite created.");
        },
    );
}

fn grant_access(app: &mut App) {
    let forms = &app.ui.settings.members;
    let provider = forms.provider.text.trim().to_owned();
    let Some(grantee) = forms.grantee.clone().filter(|_| !provider.is_empty()) else {
        app.ui
            .settings
            .remote
            .lock()
            .fail("members", "Choose a member and type a provider id.");
        return;
    };
    change(
        app,
        "Could not grant access.",
        "Access granted.",
        move |api| {
            api.create_admin_grant(&grantee, &provider)
                .map_err(|e| e.to_string())
        },
    );
}

fn member_name(user: &CircleUser) -> String {
    user.display_name
        .clone()
        .filter(|n| !n.is_empty())
        .or_else(|| user.email.clone())
        .unwrap_or_else(|| user.id.clone())
}

fn day(raw: &str) -> &str {
    raw.get(..10).unwrap_or(raw)
}

fn invite_row(k: &Kit, invite: &InviteEntry) -> El {
    let status = match invite.status.as_str() {
        "active" => ui::chip(k, Tone::Ok, "Active"),
        "revoked" => ui::chip(k, Tone::Danger, "Revoked"),
        "expired" => ui::chip(k, Tone::Muted, "Expired"),
        _ => ui::chip(k, Tone::Muted, "Used up"),
    };
    let name = if invite.label.is_empty() {
        "Invite".to_owned()
    } else {
        invite.label.clone()
    };
    let mut line = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(ui::strong(k, name))
                .child(ui::small(
                    k,
                    format!(
                        "{}/{} uses left \u{b7} expires {}",
                        invite.uses_left,
                        invite.uses_total,
                        day(&invite.expires_at)
                    ),
                )),
        )
        .child(status);
    if invite.status == "active" {
        let id = invite.id.clone();
        line = line.child(ui::row_button(
            k,
            format!("invite-revoke-{id}"),
            "Revoke",
            ButtonVariant::Ghost,
            true,
            move |s| s.ui.settings.confirm = Some(Confirm::RevokeInvite(id.clone())),
        ));
    }
    col().w_full().gap(8.0).child(ui::divider(k)).child(line)
}

fn invitations(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.members;
    let mut body = Vec::new();
    let saved = data.saved_count("members");
    if saved > 0 {
        body.push(ui::once(format!("members-saved-{saved}"), |s, _| {
            s.ui.settings.members.label = TextEdit::default();
        }));
    }
    let Some(invites) = &data.invites else {
        body.push(if data.is_busy("members") {
            ui::skeleton(k)
        } else {
            ui::actions(vec![ui::neutral(k, "Load members", load_members)])
        });
        return ui::card(k, "Invitations", "", vec![], body);
    };
    if !invites.auth_enabled {
        body.push(ui::body(
            k,
            "Sign-in with invites is turned off on this server, so codes cannot be used yet.",
        ));
    }
    body.push(ui::field(
        k,
        "Invite label",
        &forms.label,
        "Who is it for",
        |s| &mut s.ui.settings.members.label,
    ));
    let uses: Vec<String> = USES.iter().map(u32::to_string).collect();
    let uses: Vec<&str> = uses.iter().map(String::as_str).collect();
    body.push(ui::choices(
        k,
        "invite-uses",
        "Uses",
        &uses,
        Some(forms.uses),
        |s: &mut App, i, _| s.ui.settings.members.uses = i,
    ));
    body.push(ui::choices(
        k,
        "invite-expiry",
        "Expires after",
        &HOURS.map(|(_, label)| label),
        Some(forms.expiry.unwrap_or(1)),
        |s: &mut App, i, _| s.ui.settings.members.expiry = Some(i),
    ));
    body.push(ui::actions(vec![ui::button(
        k,
        "Create invite",
        ButtonVariant::Submit,
        !data.is_busy("members"),
        create_invite,
    )]));
    if let Some(code) = &data.invite_code {
        let copy_code = code.clone();
        let server = app
            .session
            .credentials
            .as_ref()
            .map(|c| c.endpoint.to_string())
            .unwrap_or_else(|| app.session.server.clone());
        let instructions = format!(
            "SeraBot server: {server}\nInvite code: {code}\nChoose \"I have an invite code\" when signing in."
        );
        body.push(ui::divider(k));
        body.push(ui::strong(k, "New invite code. It is shown only once."));
        body.push(
            text(code.clone())
                .font(k.ty.body.mono())
                .color(k.c.text_base)
                .wrap()
                .w_full(),
        );
        body.push(ui::actions(vec![
            ui::button_tx(
                k,
                "Copy code",
                ButtonVariant::Neutral,
                true,
                move |_, tx| tx.copy(copy_code.clone()),
            ),
            ui::button_tx(
                k,
                "Copy instructions",
                ButtonVariant::Neutral,
                true,
                move |_, tx| tx.copy(instructions.clone()),
            ),
            ui::ghost(k, "Dismiss", |s| {
                s.ui.settings.remote.lock().invite_code = None
            }),
        ]));
    }
    if invites.invites.is_empty() {
        body.push(ui::small(
            k,
            "No invites yet. Create one to add someone to the circle.",
        ));
    }
    for invite in &invites.invites {
        body.push(invite_row(k, invite));
    }
    let count = ui::chip(
        k,
        Tone::Muted,
        format!("{} / {} members", invites.user_count, invites.max_users),
    );
    ui::card(k, "Invitations", "", vec![count], body)
}

fn circle(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let mut body = Vec::new();
    match &data.users {
        None => body.push(ui::small(k, "Members are not loaded yet.")),
        Some(users) => {
            for user in users {
                let id = user.id.clone();
                let name = member_name(user);
                let disabled = user.status == "disabled";
                let mut line = row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(ui::strong(k, name.clone()))
                            .child(ui::small(
                                k,
                                format!("{} \u{b7} joined {}", user.role, day(&user.created_at)),
                            )),
                    )
                    .child(if disabled {
                        ui::chip(k, Tone::Warn, "Disabled")
                    } else {
                        ui::chip(k, Tone::Ok, "Active")
                    });
                if user.role != "admin" {
                    line = line.child(ui::row_button(
                        k,
                        format!("member-{id}"),
                        if disabled { "Enable" } else { "Disable" },
                        ButtonVariant::Neutral,
                        true,
                        move |s| {
                            if disabled {
                                set_member(s, id.clone(), true);
                            } else {
                                s.ui.settings.confirm =
                                    Some(Confirm::DisableMember(id.clone(), name.clone()));
                            }
                        },
                    ));
                }
                body.push(col().w_full().gap(8.0).child(ui::divider(k)).child(line));
            }
        }
    }
    ui::card(k, "Circle members", "", vec![], body)
}

fn provider_access(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.members;
    let users = data.users.clone().unwrap_or_default();
    let members: Vec<&CircleUser> = users.iter().filter(|u| u.role != "admin").collect();
    let name_of = |id: &str| {
        users
            .iter()
            .find(|u| u.id == id)
            .map(member_name)
            .unwrap_or_else(|| id.to_owned())
    };
    let mut body = Vec::new();
    if members.is_empty() {
        body.push(ui::small(
            k,
            "Nobody to share with yet. Invite a member first.",
        ));
    } else {
        let mut picks = row().w_full().flex_wrap().gap(8.0);
        for user in &members {
            let id = user.id.clone();
            let chosen = forms.grantee.as_deref() == Some(user.id.as_str());
            picks = picks.child(ui::row_button(
                k,
                format!("grantee-{id}"),
                &member_name(user),
                if chosen {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                },
                true,
                move |s| s.ui.settings.members.grantee = Some(id.clone()),
            ));
        }
        body.push(ui::strong(k, "Member"));
        body.push(picks);
        let known: Vec<&str> = app
            .session
            .state
            .providers
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        body.push(ui::field(
            k,
            "Provider id",
            &forms.provider,
            "openai",
            |s| &mut s.ui.settings.members.provider,
        ));
        if !known.is_empty() {
            body.push(ui::small(k, format!("Available: {}", known.join(", "))));
        }
        body.push(ui::actions(vec![ui::neutral(
            k,
            "Grant access",
            grant_access,
        )]));
    }
    for grant in data.provider_grants.iter().flatten().filter(|g| g.active) {
        let (grantee, provider) = (grant.grantee.clone(), grant.provider.clone());
        body.push(
            col().w_full().gap(8.0).child(ui::divider(k)).child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        ui::body(
                            k,
                            format!("{} can use {}", name_of(&grant.grantee), grant.provider),
                        )
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(ui::row_button(
                        k,
                        format!("grant-revoke-{grantee}-{provider}"),
                        "Revoke",
                        ButtonVariant::Ghost,
                        true,
                        move |s| {
                            s.ui.settings.confirm = Some(Confirm::RevokeProviderGrant(
                                grantee.clone(),
                                provider.clone(),
                            ))
                        },
                    )),
            ),
        );
    }
    ui::card(
        k,
        "Shared AI provider grants",
        "Let a member use a provider you pay for.",
        vec![],
        body,
    )
}

pub fn members(app: &App, k: &Kit) -> Vec<El> {
    let mut blocks = Vec::new();
    match app.ui.settings.remote.lock().notes.get("members") {
        Some(Ok(done)) => blocks.push(ui::notice(k, done)),
        Some(Err(error)) => blocks.push(ui::error(k, error)),
        None => {}
    }
    blocks.push(invitations(app, k));
    blocks.push(circle(app, k));
    blocks.push(provider_access(app, k));
    blocks
}

// Audit log.

fn params(app: &App, limit: usize) -> AuditQueryParams {
    let forms = &app.ui.settings.members;
    let filled = |value: &str| (!value.is_empty()).then(|| value.to_owned());
    AuditQueryParams {
        limit: Some(limit),
        event: filled(CATEGORIES[forms.category.min(5)].0),
        tool: None,
        q: filled(forms.search.text.trim()),
    }
}

pub fn load_audit(app: &mut App) {
    let query = params(app, 150);
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "audit",
        "Could not load the audit log.",
        move |api, _| api.list_audit_filtered(&query).map_err(|e| e.to_string()),
        |data, entries| data.audit = Some(entries),
    );
}

fn export_audit(_: &mut App, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Export audit log".into(),
        file_name: Some("serabot-audit.csv".into()),
        ..Default::default()
    }
    .filter("CSV", &["csv"]);
    tx.save_file(options, |s: &mut App, result, _| match result {
        Ok(Some(path)) => write_audit(s, path),
        Ok(None) => {}
        Err(error) => {
            s.ui.settings
                .remote
                .lock()
                .fail("audit", format!("Could not open the save dialog. {error}"))
        }
    });
}

fn write_audit(app: &mut App, path: PathBuf) {
    let query = params(app, 2000);
    let creds = app.session.credentials.clone();
    watch(app);
    app.ui.settings.remote.run(
        creds,
        "audit",
        "Could not export the audit log.",
        move |api, _| {
            let bytes = api.export_audit_csv(&query).map_err(|e| e.to_string())?;
            std::fs::write(&path, bytes)
                .map_err(|e| format!("The file could not be written: {e}."))?;
            Ok(path.display().to_string())
        },
        |data, path| data.ok("audit", format!("Exported audit CSV to {path}.")),
    );
}

fn matches(entry: &AuditEntry, needle: &str) -> bool {
    needle.is_empty()
        || [
            entry.event.as_str(),
            entry.tool.as_deref().unwrap_or_default(),
            entry.actor.as_str(),
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(needle))
}

fn audit_row(k: &Kit, entry: &AuditEntry) -> El {
    let when = entry.at.get(..16).unwrap_or(&entry.at).replace('T', " ");
    let tool = entry
        .tool
        .as_deref()
        .map(|t| format!(" \u{b7} {t}"))
        .unwrap_or_default();
    col()
        .w_full()
        .gap(2.0)
        .child(ui::divider(k))
        .child(ui::strong(k, format!("{}{tool}", entry.event)))
        .child(ui::small(k, format!("{when} \u{b7} {}", entry.actor)))
}

pub fn audit(app: &App, k: &Kit) -> Vec<El> {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.members;
    let busy = data.is_busy("audit");
    let mut body = Vec::new();
    match data.notes.get("audit") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    body.push(ui::choices(
        k,
        "audit-category",
        "Category",
        &CATEGORIES.map(|(_, label)| label),
        Some(forms.category),
        |s: &mut App, i, _| {
            s.ui.settings.members.category = i;
            load_audit(s);
        },
    ));
    body.push(
        rune_kit::TextInput::new(&forms.search)
            .label("Search the audit log")
            .placeholder("Event, tool or person. Press Enter to search the server.")
            .width(None)
            .on_edit(|s: &mut App| &mut s.ui.settings.members.search)
            .on_submit(|s: &mut App, _| load_audit(s))
            .build(k)
            .key("input-audit-search"),
    );
    let needle = forms.search.text.trim().to_lowercase();
    match &data.audit {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(entries) => {
            let shown: Vec<&AuditEntry> = entries.iter().filter(|e| matches(e, &needle)).collect();
            if shown.is_empty() {
                body.push(ui::small(k, "No audit entry matches."));
            }
            body.extend(shown.into_iter().map(|e| audit_row(k, e)));
        }
    }
    let aside = vec![
        ui::button_tx(k, "Export CSV", ButtonVariant::Neutral, !busy, export_audit),
        ui::ghost(k, "Refresh", load_audit).key("audit-refresh"),
    ];
    vec![ui::card(
        k,
        "Audit log",
        "What happened, who did it and when. Newest 150 shown.",
        aside,
        body,
    )]
}
