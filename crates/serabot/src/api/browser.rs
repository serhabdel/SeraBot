//! Owner API for the live browser view and browser profiles. Every route acts
//! on the sessions and profiles of the authenticated user only: the user id
//! comes from the bearer token, never from the path or body.
//!
//! One Chrome per (user, profile). The 0.14 single-session routes are aliases
//! for the `default` profile; `/v1/browser/sessions/{id}/...` addresses any
//! profile by its id.

use super::browser_live::{BrowserInput, add_live, input_for};
use super::*;
use crate::browser::accounts::AccountStatus;
use crate::browser::guard::validate_resolved;
use crate::browser::signin::signin_helper_statuses;
use crate::browser::{BrowserManager, Controller, SigninMemory};
use crate::browser_profiles::{
    BrowserProfile, DEFAULT_PROFILE, MAX_PROFILE_NAME_CHARS, remove_profile_dir, valid_profile_id,
};

pub(super) fn manager(state: &ApiState) -> Result<&Arc<BrowserManager>> {
    state
        .browser
        .as_ref()
        .ok_or_else(|| SeraError::NotFound("browser is not enabled".into()))
}

/// A profile from a request path; unknown or malformed ids are a 404.
pub(super) fn existing_profile(
    state: &ApiState,
    user: &ActingUser,
    id: &str,
) -> Result<BrowserProfile> {
    if !valid_profile_id(id) {
        return Err(SeraError::NotFound(format!("browser profile {id}")));
    }
    state
        .store
        .get_browser_profile(&user.id, id)?
        .ok_or_else(|| SeraError::NotFound(format!("browser profile {id}")))
}

async fn status_for(state: &ApiState, user: &ActingUser, profile: &str) -> Result<Json<Value>> {
    match state.browser.as_ref() {
        Some(browser) => {
            let mut info = browser.info(&user.id, profile).await.to_json();
            add_live(browser, &user.id, profile, &mut info).await;
            Ok(Json(info))
        }
        None => Ok(Json(json!({
            "active": false,
            "controller": "bot",
            "updated_at": Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        }))),
    }
}

/// `?q=` caps the starting JPEG quality (20..=90) so the owner view can trade
/// size for speed over a slow link (0.74.36).
#[derive(Debug, Deserialize)]
pub(super) struct ScreenshotQuery {
    q: Option<u32>,
}

async fn screenshot_quality_for(
    state: &ApiState,
    user: &ActingUser,
    profile: &str,
    default_q: u32,
) -> Result<Response> {
    let bytes = manager(state)?
        .screenshot_quality(&user.id, profile, default_q)
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

async fn controller_for(
    state: &ApiState,
    user: &ActingUser,
    profile: &str,
    controller: Controller,
) -> Result<Json<Value>> {
    let browser = manager(state)?;
    browser
        .set_controller(&user.id, profile, controller)
        .await?;
    session_reply(
        state,
        user,
        profile,
        browser.info(&user.id, profile).await.to_json(),
    )
    .await
}

/// The shape the desktop expects for a session: the live info plus the
/// profile `id` and `profile_name` (the list route adds the same two).
pub(super) async fn session_reply(
    state: &ApiState,
    user: &ActingUser,
    profile: &str,
    mut info: Value,
) -> Result<Json<Value>> {
    let name = state
        .store
        .get_browser_profile(&user.id, profile)?
        .map(|p| p.name)
        .unwrap_or_else(|| profile.to_owned());
    info["id"] = json!(profile);
    info["profile_name"] = json!(name);
    if let Some(browser) = state.browser.as_ref() {
        add_live(browser, &user.id, profile, &mut info).await;
    }
    Ok(Json(info))
}

async fn close_for(state: &ApiState, user: &ActingUser, profile: &str) -> Result<Json<Value>> {
    let closed = manager(state)?.close(&user.id, profile).await;
    Ok(Json(json!({"closed": closed})))
}

// ---- 0.14 single-session routes: aliases for the default profile ----

/// `GET /v1/browser`. A disabled browser reads as simply not active.
pub(super) async fn browser_status(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    status_for(&state, &user, DEFAULT_PROFILE).await
}

/// `GET /v1/browser/screenshot` returns a JPEG (<= 1280 px wide, <= 512 KiB).
/// `?q=` caps the starting JPEG quality (0.74.36).
pub(super) async fn browser_screenshot(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<ScreenshotQuery>,
) -> Result<Response> {
    screenshot_quality_for(&state, &user, DEFAULT_PROFILE, query.q.unwrap_or(70)).await
}

pub(super) async fn browser_takeover(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    controller_for(&state, &user, DEFAULT_PROFILE, Controller::User).await
}

pub(super) async fn browser_handback(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    controller_for(&state, &user, DEFAULT_PROFILE, Controller::Bot).await
}

pub(super) async fn browser_close(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    close_for(&state, &user, DEFAULT_PROFILE).await
}

/// `POST /v1/browser/input`, only while the user holds control.
pub(super) async fn browser_input(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(input): Json<BrowserInput>,
) -> Result<Json<Value>> {
    input_for(&state, &user, DEFAULT_PROFILE, input).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AutofillRequest {
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    submit: Option<bool>,
}

/// `POST /v1/browser/autofill`: 1-click credential autofill for the human user
/// in control of the browser. Resolves matching Vault credentials for the
/// current HTTPS page, fills username/password fields, and audits without
/// logging or returning any secret value.
pub(super) async fn browser_autofill(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    body: Option<Json<AutofillRequest>>,
) -> Result<Json<Value>> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let profile = req
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PROFILE);
    if profile != DEFAULT_PROFILE {
        let _ = existing_profile(&state, &user, profile)?;
    }
    let browser = manager(&state)?;
    let lease = browser.user_lease(&user.id, profile).await?;
    let (info, outline) = lease.backend().snapshot().await?;
    let host = crate::browser::tools::secret_page_host(&info.url)?;
    let secret_name = match req
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(name) => name.to_owned(),
        None => {
            crate::vault::find_matching_password_entry(&state.users, &user.id, &host)?
                .ok_or_else(|| {
                    SeraError::NotFound(format!("no matching vault credential for {host}"))
                })?
                .name
        }
    };
    let password = crate::vault_providers::resolve_for_browser(
        &state.users,
        &state.vault_providers,
        &user.id,
        &secret_name,
        &host,
        crate::vault::VaultField::Value,
    )
    .await?;
    let username = crate::vault_providers::resolve_for_browser(
        &state.users,
        &state.vault_providers,
        &user.id,
        &secret_name,
        &host,
        crate::vault::VaultField::Username,
    )
    .await
    .ok();
    let after = lease.backend().info().await?;
    if crate::browser::tools::secret_page_host(&after.url)
        .ok()
        .as_deref()
        != Some(host.as_str())
    {
        return Err(SeraError::Validation(
            "the page moved; not filling credentials".into(),
        ));
    }
    lease.remember_secret(&secret_name, &password);
    let (username_ref, password_ref) = crate::browser::tools::find_credential_refs(&outline);
    if username_ref.is_none() && password_ref.is_none() {
        return Err(SeraError::Validation(
            "no login form fields found on the current page".into(),
        ));
    }
    let mut username_filled = false;
    if let (Some(uref), Some(uname)) = (&username_ref, &username) {
        lease
            .backend()
            .type_ref(uref, uname.as_str(), false)
            .await
            .map_err(|error| SeraError::External(lease.redact(&error.to_string())))?;
        username_filled = true;
    }
    let mut password_filled = false;
    if let Some(pref) = &password_ref {
        lease
            .backend()
            .type_ref(pref, password.as_str(), req.submit.unwrap_or(false))
            .await
            .map_err(|error| SeraError::External(lease.redact(&error.to_string())))?;
        password_filled = true;
    }
    state.store.record_audit(
        &user.id,
        "browser.autofill",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "profile": profile,
            "secret": secret_name,
            "host": host,
            "username_filled": username_filled,
            "password_filled": password_filled,
        })),
    )?;
    Ok(Json(json!({
        "filled": true,
        "secret": secret_name,
        "host": host,
        "username_filled": username_filled,
        "password_filled": password_filled,
    })))
}

// ---- 0.16 per-profile session routes ----

fn sessions_envelope(state: &ApiState, sessions: Vec<Value>) -> Value {
    json!({
        "sessions": sessions,
        "idle_timeout_secs": state.config.browser.idle_timeout_secs,
        // 0.74.39: adaptive live view kill switch (bot-driven cadence off).
        "live_adaptive": state.config.browser.live_adaptive,
        "signin_helpers": signin_helper_statuses(),
    })
}

/// `GET /v1/browser/sessions` — one entry per profile of the acting user.
pub(super) async fn sessions_list(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let profiles = state.store.list_browser_profiles(&user.id)?;
    let live = match state.browser.as_ref() {
        Some(browser) => browser.user_sessions(&user.id).await,
        None => Vec::new(),
    };
    let mut sessions = profiles
        .into_iter()
        .map(|profile| {
            let mut entry = match live.iter().find(|(id, _)| *id == profile.id) {
                Some((_, info)) => info.to_json(),
                None => json!({
                    "active": false,
                    "controller": "bot",
                    "updated_at": profile
                        .last_used_at
                        .clone()
                        .unwrap_or_else(|| profile.created_at.clone()),
                }),
            };
            entry["id"] = json!(profile.id);
            entry["profile_name"] = json!(profile.name);
            entry
        })
        .collect::<Vec<_>>();
    if let Some(browser) = state.browser.as_ref() {
        for entry in &mut sessions {
            let profile = entry["id"].as_str().unwrap_or_default().to_owned();
            add_live(browser, &user.id, &profile, entry).await;
        }
    }
    Ok(Json(sessions_envelope(&state, sessions)))
}

/// `POST /v1/browser/sessions/{id}/open`: start this profile's browser when it
/// is not running, so the owner can open a browser from the Browser page without
/// an agent. An already running browser is left as it is.
pub(super) async fn session_open(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    browser.open_session(&user.id, &id).await?;
    session_reply(
        &state,
        &user,
        &id,
        browser.info(&user.id, &id).await.to_json(),
    )
    .await
}

pub(super) async fn session_screenshot(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Query(query): Query<ScreenshotQuery>,
) -> Result<Response> {
    existing_profile(&state, &user, &id)?;
    screenshot_quality_for(&state, &user, &id, query.q.unwrap_or(70)).await
}

/// `GET /v1/browser/sessions/{id}/accounts` — which external accounts this
/// profile is signed into, from cookie names only (never values). Read-only.
pub(super) async fn session_accounts(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    let accounts: Vec<AccountStatus> = browser.account_status(&user.id, &id).await?;
    state.store.record_audit(
        &user.id,
        "browser.accounts",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"profile": id, "signed_in": accounts.iter().filter(|a| a.signed_in).map(|a| a.id).collect::<Vec<_>>()})),
    )?;
    Ok(Json(json!({"profile": id, "accounts": accounts})))
}

pub(super) async fn session_takeover(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    controller_for(&state, &user, &id, Controller::User).await
}

pub(super) async fn session_handback(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    controller_for(&state, &user, &id, Controller::Bot).await
}

pub(super) async fn session_close(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    close_for(&state, &user, &id).await
}

pub(super) async fn session_input(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(input): Json<BrowserInput>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    input_for(&state, &user, &id, input).await
}

// ---- tabs (user, while holding control) ----

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TabOpen {
    url: String,
}

fn valid_tab_id(id: &str) -> bool {
    id.strip_prefix('t')
        .is_some_and(|n| !n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `POST /v1/browser/sessions/{id}/tabs` `{"url"}` - a new active tab. Like
/// `input`, only while the user holds control, and public URLs only.
pub(super) async fn session_tab_open(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<TabOpen>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    let url = validate_resolved(&body.url).await?;
    let lease = browser.user_lease(&user.id, &id).await?;
    lease.note_navigation(url.as_str());
    lease.backend().open_tab(url.as_str()).await?;
    drop(lease);
    session_reply(
        &state,
        &user,
        &id,
        browser.info(&user.id, &id).await.to_json(),
    )
    .await
}

async fn tab_op(
    state: &ApiState,
    user: &ActingUser,
    id: &str,
    tab: &str,
    close: bool,
) -> Result<Json<Value>> {
    existing_profile(state, user, id)?;
    if !valid_tab_id(tab) {
        return Err(SeraError::NotFound(format!("browser tab {tab}")));
    }
    let browser = manager(state)?;
    let lease = browser.user_lease(&user.id, id).await?;
    if close {
        lease.backend().close_tab(tab).await?;
    } else {
        lease.backend().switch_tab(tab).await?;
        if let Ok(page) = lease.backend().info().await {
            lease.note_navigation(&page.url);
        }
    }
    drop(lease);
    session_reply(state, user, id, browser.info(&user.id, id).await.to_json()).await
}

/// `POST /v1/browser/sessions/{id}/tabs/{tab}/switch`
pub(super) async fn session_tab_switch(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, tab)): Path<(String, String)>,
) -> Result<Json<Value>> {
    tab_op(&state, &user, &id, &tab, false).await
}

/// `POST /v1/browser/sessions/{id}/tabs/{tab}/close`
pub(super) async fn session_tab_close(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, tab)): Path<(String, String)>,
) -> Result<Json<Value>> {
    tab_op(&state, &user, &id, &tab, true).await
}

// ---- profiles ----

fn profile_json(profile: &BrowserProfile, bots: Vec<String>) -> Value {
    let mut value = json!({
        "id": profile.id,
        "name": profile.name,
        "is_default": profile.is_default,
        "bots": bots,
        "created_at": profile.created_at,
    });
    if let Some(last_used_at) = &profile.last_used_at {
        value["last_used_at"] = json!(last_used_at);
    }
    value
}

fn profile_bots(
    state: &ApiState,
    user: &ActingUser,
) -> Result<std::collections::HashMap<String, Vec<String>>> {
    let ids = state
        .runtime
        .fleet()
        .configured(&user.id)?
        .into_iter()
        .map(|bot| bot.id)
        .collect::<Vec<_>>();
    state.store.browser_profile_bots(&user.id, &ids)
}

/// `GET /v1/browser/profiles`
pub(super) async fn profiles_list(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let profiles = state.store.list_browser_profiles(&user.id)?;
    let mut bots = profile_bots(&state, &user)?;
    let list = profiles
        .iter()
        .map(|profile| profile_json(profile, bots.remove(&profile.id).unwrap_or_default()))
        .collect::<Vec<_>>();
    Ok(Json(json!({"profiles": list})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProfileNameRequest {
    name: String,
}

fn scanned_profile_name(state: &ApiState, user: &ActingUser, name: &str) -> Result<()> {
    if name.chars().count() > MAX_PROFILE_NAME_CHARS * 4 {
        return Err(SeraError::Validation("the profile name is too long".into()));
    }
    state.runtime.scan_owner_output(&user.id, name)
}

/// `POST /v1/browser/profiles` `{"name"}`
pub(super) async fn profile_create(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<ProfileNameRequest>,
) -> Result<Json<Value>> {
    scanned_profile_name(&state, &user, &request.name)?;
    let profile = state
        .store
        .create_browser_profile(&user.id, &request.name)?;
    state.store.record_audit(
        &user.id,
        "browser.profile.created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"id": profile.id})),
    )?;
    Ok(Json(profile_json(&profile, Vec::new())))
}

/// `PUT /v1/browser/profiles/{id}` `{"name"}`
pub(super) async fn profile_rename(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<ProfileNameRequest>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    scanned_profile_name(&state, &user, &request.name)?;
    let profile = state
        .store
        .rename_browser_profile(&user.id, &id, &request.name)?;
    let mut bots = profile_bots(&state, &user)?;
    Ok(Json(profile_json(
        &profile,
        bots.remove(&profile.id).unwrap_or_default(),
    )))
}

/// `DELETE /v1/browser/profiles/{id}` — closes the session, removes the
/// Chrome directory and points the profile's bots back at `default`.
pub(super) async fn profile_delete(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    if id == DEFAULT_PROFILE {
        return Err(SeraError::InvalidState(
            "the default browser profile cannot be deleted".into(),
        ));
    }
    let mut data_removed = false;
    if let Some(browser) = state.browser.as_ref() {
        browser.close(&user.id, &id).await;
        if let Some(base) = browser.base_dir() {
            // Removed before the row, so a failure leaves the profile to retry.
            data_removed = remove_profile_dir(base, &user.id, &id)?;
        }
    }
    let reassigned = state.store.delete_browser_profile(&user.id, &id)?;
    state.store.record_audit(
        &user.id,
        "browser.profile.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"id": id, "reassigned_bots": reassigned, "data_removed": data_removed})),
    )?;
    Ok(Json(json!({
        "deleted": true,
        "id": id,
        "reassigned_bots": reassigned,
    })))
}

// ---- social accounts profile ----

pub const SOCIAL_PROFILE_ID: &str = "social";

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SocialPlatform {
    pub id: &'static str,
    pub name: &'static str,
    pub login_url: &'static str,
    pub domain: &'static str,
}

pub const SOCIAL_PLATFORMS: &[SocialPlatform] = &[
    SocialPlatform {
        id: "linkedin",
        name: "LinkedIn",
        login_url: "https://www.linkedin.com/login",
        domain: "linkedin.com",
    },
    SocialPlatform {
        id: "instagram",
        name: "Instagram",
        login_url: "https://www.instagram.com/accounts/login/",
        domain: "instagram.com",
    },
    SocialPlatform {
        id: "x",
        name: "X",
        login_url: "https://x.com/i/flow/login",
        domain: "x.com",
    },
    SocialPlatform {
        id: "facebook",
        name: "Facebook",
        login_url: "https://www.facebook.com/login/",
        domain: "facebook.com",
    },
];

/// Providers that refuse this browser; their connector is the supported route.
const CONNECTOR_ONLY: &[&str] = &["google", "youtube"];

/// A platform with what was last seen about the member's sign-in there:
/// `signed_in`, `needs_you`, `refused` or `unknown`. The newer of the last
/// refusal page and the last account check wins.
fn platform_status(platform: &SocialPlatform, memory: Option<&SigninMemory>) -> Value {
    let block = memory
        .and_then(|memory| memory.block.as_ref())
        .filter(|(block, _)| block.provider == platform.id);
    let checked = memory
        .and_then(|memory| memory.accounts.as_ref())
        .and_then(|(accounts, at)| {
            accounts
                .iter()
                .find(|account| account.id == platform.id)
                .map(|account| (account.signed_in, *at))
        });
    let (state, message, at) = match (block, checked) {
        (Some((block, at)), checked) if checked.is_none_or(|(_, seen)| *at >= seen) => {
            (block.kind, Some(block.message), Some(*at))
        }
        (_, Some((true, at))) => ("signed_in", None, Some(at)),
        (_, Some((false, at))) => ("needs_you", None, Some(at)),
        _ => ("unknown", None, None),
    };
    let mut value = json!(platform);
    value["state"] = json!(state);
    if let Some(message) = message {
        value["message"] = json!(message);
    }
    if let Some(at) = at {
        value["checked_at"] = json!(at.to_rfc3339_opts(SecondsFormat::Secs, true));
    }
    value
}

/// `GET /v1/browser/social/status`: UID-scoped status of the dedicated `"social"`
/// browser profile, its assigned bots, and the supported social platforms.
pub(super) async fn browser_social_status(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let profile_exists = state
        .store
        .get_browser_profile(&user.id, SOCIAL_PROFILE_ID)?
        .is_some();
    let mut bots = profile_bots(&state, &user)?;
    let assigned_bots = bots.remove(SOCIAL_PROFILE_ID).unwrap_or_default();
    let (active, controller, url) = match state.browser.as_ref() {
        Some(browser) => {
            let info = browser.info(&user.id, SOCIAL_PROFILE_ID).await;
            let controller = match info.controller {
                Controller::Bot => "bot",
                Controller::User => "user",
            };
            (info.active, controller, info.url)
        }
        None => (false, "bot", None),
    };
    let memory = state
        .browser
        .as_ref()
        .and_then(|browser| browser.last_block(&user.id, SOCIAL_PROFILE_ID));
    let platforms = SOCIAL_PLATFORMS
        .iter()
        .map(|platform| platform_status(platform, memory.as_ref()))
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "profile_id": SOCIAL_PROFILE_ID,
        "profile_exists": profile_exists,
        "active": active,
        "session_id": active.then_some(SOCIAL_PROFILE_ID),
        "controller": controller,
        "url": url,
        "assigned_bots": assigned_bots,
        "platforms": platforms,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SocialOpenRequest {
    platform: String,
}

/// `POST /v1/browser/social/open`: ensure the `"social"` browser profile
/// exists, launch it under owner control, navigate to the platform's login URL,
/// audit `browser.social_open`, and return the session JSON.
pub(super) async fn browser_social_open(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(req): Json<SocialOpenRequest>,
) -> Result<Json<Value>> {
    let platform_id = req.platform.trim().to_ascii_lowercase();
    if CONNECTOR_ONLY.contains(&platform_id.as_str()) {
        return Err(SeraError::Rejected {
            code: "use_google_connector",
            message: "Google refuses sign-in from SeraBot's server browser. Use the Google connector (Connectors → Google) for Gmail, Drive and Calendar.".into(),
        });
    }
    let platform = SOCIAL_PLATFORMS
        .iter()
        .find(|p| p.id == platform_id)
        .ok_or_else(|| {
            SeraError::Validation(format!("unknown social platform: {}", req.platform))
        })?;

    let browser = manager(&state)?;

    if state
        .store
        .get_browser_profile(&user.id, SOCIAL_PROFILE_ID)?
        .is_none()
    {
        state.store.create_browser_profile(&user.id, "Social")?;
    }

    browser.open_session(&user.id, SOCIAL_PROFILE_ID).await?;
    browser
        .set_controller(&user.id, SOCIAL_PROFILE_ID, Controller::User)
        .await?;
    let lease = browser.user_lease(&user.id, SOCIAL_PROFILE_ID).await?;
    let page = lease.backend().navigate(platform.login_url).await?;
    lease.note_navigation(&page.url);
    browser.note_signin_url(&user.id, SOCIAL_PROFILE_ID, &page.url);
    drop(lease);

    state.store.record_audit(
        &user.id,
        "browser.social_open",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "platform": platform.id })),
    )?;

    session_reply(
        &state,
        &user,
        SOCIAL_PROFILE_ID,
        browser.info(&user.id, SOCIAL_PROFILE_ID).await.to_json(),
    )
    .await
}
