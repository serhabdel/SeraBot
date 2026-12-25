use super::*;
use serabot_desktop::Approval;
use serabot_desktop::standing_grants::{
    StandingGrantRow, StandingGrantsSnapshot, active_grants, grant_destination_label,
    grant_matches, short_hash,
};

fn filter_items(
    approvals: Vec<Approval>,
    snapshot: &StandingGrantsSnapshot,
    needle: &str,
) -> (Vec<Approval>, Vec<StandingGrantRow>) {
    let filtered_approvals = approvals
        .into_iter()
        .filter(|approval| {
            needle.is_empty()
                || approval.tool.to_lowercase().contains(needle)
                || approval.summary.to_lowercase().contains(needle)
        })
        .collect();
    let filtered_grants = active_grants(snapshot)
        .into_iter()
        .filter(|grant| grant_matches(grant, needle))
        .cloned()
        .collect();
    (filtered_approvals, filtered_grants)
}

fn pulse_busy(mut busy: Signal<Option<String>>, id: String) {
    busy.set(Some(id.clone()));
    spawn(async move {
        let mut done = dioxus::document::eval(CONFIRM_RESET_JS);
        let _ = done.recv::<bool>().await;
        if busy.read().as_deref() == Some(id.as_str()) {
            busy.set(None);
        }
    });
}

/// WebAuthn `navigator.credentials.get` ceremony (0.75.6). `__OPTIONS__` is
/// replaced with the server's request-options JSON. Returns
/// `{ ok, credential | error }` with every ArrayBuffer base64url-encoded.
const WEBAUTHN_GET_JS: &str = r#"
(async () => {
  const opts = __OPTIONS__;
  const b64urlToBuf = (b64) => {
    b64 = String(b64).replace(/-/g, '+').replace(/_/g, '/');
    while (b64.length % 4) b64 += '=';
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return bytes.buffer;
  };
  const bufToB64url = (buf) => {
    const bytes = new Uint8Array(buf);
    let bin = '';
    for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  };
  try {
    const publicKey = {
      challenge: b64urlToBuf(opts.challenge),
      rpId: opts.rpId,
      allowCredentials: (opts.allowCredentials || []).map((c) => ({ type: 'public-key', id: b64urlToBuf(c.id) })),
      userVerification: opts.userVerification || 'required',
      timeout: opts.timeout || 60000,
    };
    const cred = await navigator.credentials.get({ publicKey });
    if (!cred) return { ok: false, error: 'No passkey was selected.' };
    const r = cred.response;
    return {
      ok: true,
      credential: {
        id: cred.id,
        rawId: bufToB64url(cred.rawId),
        type: cred.type,
        response: {
          authenticatorData: bufToB64url(r.authenticatorData),
          clientDataJSON: bufToB64url(r.clientDataJSON),
          signature: bufToB64url(r.signature),
          userHandle: r.userHandle ? bufToB64url(r.userHandle) : null,
        },
      },
    };
  } catch (e) {
    return { ok: false, error: String(e && e.message ? e.message : e) };
  }
})()
"#;

/// Run a blocking API call on a dedicated thread so the UI never blocks
/// (the desktop `ApiClient` is synchronous), mirroring the citation fetch.
async fn run_api<T: Send + 'static>(
    session: Signal<Session>,
    call: impl FnOnce(&serabot_desktop::ApiClient) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let Some(creds) = session.read().credentials.clone() else {
        return Err("Not signed in.".to_owned());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("serabot-webauthn".into())
        .spawn(move || {
            let result =
                serabot_desktop::ApiClient::new(creds.endpoint.clone(), creds.token.clone())
                    .map_err(|e| e.to_string())
                    .and_then(|client| call(&client));
            let _ = tx.send(result);
        })
        .map_err(|e| format!("Could not start request thread: {e}"))?;
    rx.await
        .map_err(|_| "Request thread exited unexpectedly.".to_owned())?
}

/// The full step-up ceremony: fresh challenge, webview passkey prompt, then
/// confirm the approval with the signed assertion.
async fn run_ceremony(session: Signal<Session>, approval_id: &str) -> Result<(), String> {
    let approval = approval_id.to_owned();
    let options = run_api(session, move |client| {
        client
            .webauthn_assert_options(Some(&approval))
            .map_err(|e| e.to_string())
    })
    .await?;
    let options = options
        .get("options")
        .cloned()
        .ok_or_else(|| "The server returned no assertion options.".to_owned())?;

    let script = WEBAUTHN_GET_JS.replace("__OPTIONS__", &options.to_string());
    let outcome = dioxus::document::eval(&script)
        .await
        .map_err(|e| format!("Passkey prompt failed: {e}"))?;
    if outcome.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(outcome
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Passkey confirmation was cancelled.")
            .to_owned());
    }
    let credential = outcome
        .get("credential")
        .cloned()
        .ok_or_else(|| "The passkey returned no credential.".to_owned())?;

    let id = approval_id.to_owned();
    run_api(session, move |client| {
        client
            .webauthn_confirm_approval(&id, &credential)
            .map_err(|e| e.to_string())
    })
    .await?;
    Ok(())
}

/// Entry point for the card's "Confirm with passkey" button.
fn confirm_with_passkey(
    mut session: Signal<Session>,
    approval_id: String,
    mut busy_id: Signal<Option<String>>,
    mut error: Signal<Option<String>>,
) {
    busy_id.set(Some(approval_id.clone()));
    error.set(None);
    spawn(async move {
        let result = run_ceremony(session, &approval_id).await;
        busy_id.set(None);
        match result {
            Ok(()) => session.write().refresh_approvals(),
            Err(message) => error.set(Some(message)),
        }
    });
}

#[component]
pub(super) fn ApprovalsView(session: Signal<Session>) -> Element {
    let mut filter = use_signal(String::new);
    let mut confirm_revoke = use_signal(|| None::<String>);
    let busy_id = use_signal(|| None::<String>);
    let mut webauthn_error = use_signal(|| None::<String>);

    let approvals_loaded = session.read().state.approvals_loaded;
    let approvals = session.read().state.approvals.clone();
    let grants_snapshot = session.read().state.standing_grants.clone();
    let grants_loaded = session.read().state.standing_grants_loaded;

    let needle = filter().trim().to_lowercase();
    let (filtered_approvals, filtered_grants) = filter_items(approvals, &grants_snapshot, &needle);

    let approvals_empty = filtered_approvals.is_empty();
    let grants_empty = filtered_grants.is_empty();
    let confirm_revoke_id = confirm_revoke();
    let active_busy = busy_id();
    let has_any = !approvals_loaded
        || !grants_loaded
        || !approvals_empty
        || !grants_empty
        || !needle.is_empty();

    rsx! {
        div { class: "pane",
            div { class: "pane-head",
                div {
                    h1 { class: "pane-title", "Approvals" }
                    p { class: "muted", "Each decision binds the exact payload, destination, hash, policy and expiry." }
                }
                button {
                    class: "btn ghost",
                    r#type: "button",
                    onclick: move |_| session.write().refresh_approvals(),
                    Icon { name: "refresh", size: 14 }
                    " Refresh list"
                }
            }
            div { class: "pane-body",
                if has_any {
                    div { class: "approval-filter",
                        input {
                            id: "approvals-search",
                            class: "input",
                            r#type: "search",
                            "aria-label": "Filter approvals and standing grants",
                            placeholder: "Filter by tool, summary, or destination\u{2026}",
                            value: "{filter}",
                            oninput: move |event| filter.set(event.value()),
                            onkeydown: move |event: KeyboardEvent| {
                                if event.key() == Key::Escape {
                                    if confirm_revoke.read().is_some() {
                                        confirm_revoke.set(None);
                                    }
                                    if !filter.read().is_empty() {
                                        event.prevent_default();
                                        filter.set(String::new());
                                    }
                                }
                            },
                        }
                        if !needle.is_empty() {
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                onclick: move |_| filter.set(String::new()),
                                "Clear"
                            }
                        }
                    }
                }

                if let Some(message) = webauthn_error() {
                    div { class: "conv-confirm", role: "alert",
                        span { class: "tiny", "{message}" }
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: move |_| webauthn_error.set(None),
                            "Dismiss"
                        }
                    }
                }

                section { class: "ap-section", "aria-label": "Pending approvals",
                    div { class: "row",
                        h2 { class: "section-title", "Waiting for you" }
                        if approvals_loaded && !approvals_empty {
                            span { class: "chip accent", "{filtered_approvals.len()}" }
                        }
                    }
                    if !approvals_loaded {
                        div { class: "ap-list",
                            div { class: "ap-row skeleton block", " " }
                        }
                    } else if approvals_empty {
                        div { class: "empty",
                            div { class: "empty-icon", Icon { name: "shield", size: 20 } }
                            h3 { class: "empty-title",
                                if needle.is_empty() { "Nothing waiting for approval" } else { "No matching approvals" }
                            }
                            p { class: "empty-text",
                                if needle.is_empty() {
                                    "Requests that need your OK appear here first."
                                } else {
                                    "Try clearing the filter to see all pending requests."
                                }
                            }
                        }
                    } else {
                        div { class: "ap-cards-list", role: "list",
                            for approval in filtered_approvals {
                                {
                                    let id = approval.id.clone();
                                    let webauthn_required = approval.webauthn_required;
                                    let row_busy = active_busy.as_deref() == Some(id.as_str());
                                    rsx! {
                                        div { key: "{id}", role: "listitem",
                                            crate::ui_cards::ApprovalCard {
                                                session,
                                                id: approval.id,
                                                tool: approval.tool,
                                                risk_tier: approval.risk_tier,
                                                summary: approval.summary,
                                                expires_at: approval.expires_at,
                                                compact: false,
                                                allow_standing_grant: true,
                                                busy: row_busy,
                                                webauthn_required: webauthn_required,
                                                on_decide: {
                                                    let id = id.clone();
                                                    move |decision| {
                                                        confirm_revoke.set(None);
                                                        pulse_busy(busy_id, id.clone());
                                                        session.write().decide(id.clone(), decision);
                                                    }
                                                },
                                                on_webauthn: {
                                                    move |approval_id| {
                                                        confirm_revoke.set(None);
                                                        confirm_with_passkey(
                                                            session,
                                                            approval_id,
                                                            busy_id,
                                                            webauthn_error,
                                                        );
                                                    }
                                                },
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                section { class: "card-section", "aria-label": "Standing grants",
                    div { class: "row",
                        h2 { class: "section-title", "Standing grants" }
                        if grants_loaded && !grants_empty {
                            span { class: "chip", "{filtered_grants.len()}" }
                        }
                    }
                    p { class: "muted", "Tools you chose Always for. Revoke to require approval again." }
                    if !grants_loaded {
                        div { class: "card-grid",
                            div { class: "card skeleton block", " " }
                        }
                    } else if grants_empty {
                        p { class: "muted",
                            if needle.is_empty() { "No active standing grants." } else { "No standing grants match this filter." }
                        }
                    } else {
                        div { class: "card-grid",
                            for grant in filtered_grants {
                                {
                                    let row_busy = active_busy.as_deref() == Some(grant.id.as_str());
                                    let confirming_revoke = confirm_revoke_id.as_deref() == Some(grant.id.as_str());
                                    let since = stamp(&grant.created_at);
                                    let dest = grant_destination_label(&grant);
                                    let hash_short = short_hash(&grant.canonical_hash);
                                    rsx! {
                                        div { class: "card", key: "{grant.id}",
                                            div { class: "card-head",
                                                span { class: "chip accent", "{grant.tool}" }
                                                span { class: "tiny muted", title: "{grant.created_at}", "since {since}" }
                                            }
                                            p { class: "card-sub", "Destination: {dest}" }
                                            p { class: "tiny muted",
                                                "Hash "
                                                span { class: "chip mono", title: "{grant.canonical_hash}", "{hash_short}" }
                                            }
                                            div { class: "card-actions",
                                                if confirming_revoke {
                                                    div { class: "conv-confirm",
                                                        button {
                                                            class: "btn danger sm",
                                                            r#type: "button",
                                                            disabled: row_busy,
                                                            onclick: {
                                                                let id = grant.id.clone();
                                                                move |_| {
                                                                    confirm_revoke.set(None);
                                                                    pulse_busy(busy_id, id.clone());
                                                                    session.write().revoke_standing_grant(id.clone());
                                                                }
                                                            },
                                                            if row_busy { "Revoking\u{2026}" } else { "Confirm revoke" }
                                                        }
                                                        button {
                                                            class: "btn ghost sm",
                                                            r#type: "button",
                                                            disabled: row_busy,
                                                            onclick: move |_| confirm_revoke.set(None),
                                                            "Cancel"
                                                        }
                                                    }
                                                } else {
                                                    button {
                                                        class: "btn danger sm",
                                                        r#type: "button",
                                                        disabled: row_busy,
                                                        onclick: {
                                                            let id = grant.id.clone();
                                                            move |_| {
                                                                confirm_revoke.set(Some(id.clone()));
                                                            }
                                                        },
                                                        if row_busy { "Revoking\u{2026}" } else { "Revoke" }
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_grants_helpers_filter_and_format() {
        let snapshot = StandingGrantsSnapshot {
            supported: true,
            grants: vec![
                StandingGrantRow {
                    id: "sg-1".into(),
                    tool: "outlook.send".into(),
                    canonical_hash: "abcdef1234567890".into(),
                    destination: None,
                    created_at: "2026-11-01T10:00:00Z".into(),
                    active: true,
                },
                StandingGrantRow {
                    id: "sg-2".into(),
                    tool: "web.search".into(),
                    canonical_hash: "1111".into(),
                    destination: Some("api.example.test".into()),
                    created_at: "2026-11-01T10:00:00Z".into(),
                    active: false,
                },
            ],
        };
        let (_, by_id) = filter_items(Vec::new(), &snapshot, "sg-1");
        assert_eq!(by_id.len(), 1);
        assert_eq!(grant_destination_label(&by_id[0]), "Any destination");
        assert_eq!(short_hash(&by_id[0].canonical_hash), "abcdef123456\u{2026}");

        let (_, inactive) = filter_items(Vec::new(), &snapshot, "sg-2");
        assert!(inactive.is_empty(), "inactive grants are excluded");
    }
}
