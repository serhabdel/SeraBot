//! Browser profiles, per-profile sessions and bot settings (0.16).
//!
//! Contract: `docs/specs/browser-profiles-contract.md`. A profile is a named
//! Chrome user-data directory; a session is the one Chrome running on a
//! profile. Everything a reply carries is bounded and checked before the UI
//! sees it, like the rest of the client.

use super::*;

pub const MAX_BROWSER_PROFILES: usize = 8;
pub const MAX_BROWSER_SESSIONS: usize = 8;
pub const MAX_PROFILE_NAME_CHARS: usize = 40;
pub const MAX_BOT_NAME_CHARS: usize = 48;
pub const MAX_BOT_SETTINGS_DESCRIPTION_CHARS: usize = 280;
pub const MAX_BOT_SETTINGS_INSTRUCTIONS_CHARS: usize = 96_000;
/// The profile every user has and nobody can delete.
pub const DEFAULT_PROFILE: &str = "default";
const MAX_BOTS_PER_PROFILE: usize = 64;

/// `^[a-z0-9][a-z0-9-]{0,31}$`.
pub fn valid_profile_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A profile name as people type it: 1-40 characters, no control characters,
/// at least one letter or digit.
pub fn valid_profile_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= MAX_PROFILE_NAME_CHARS
        && !name.chars().any(char::is_control)
        && name.chars().any(char::is_alphanumeric)
}

/// One browser profile: `GET /v1/browser/profiles`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BrowserProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub is_default: bool,
    /// Ids of the bots assigned to this profile.
    #[serde(default)]
    pub bots: Vec<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

#[derive(Deserialize)]
struct ProfileList {
    profiles: Vec<BrowserProfile>,
}

/// One tab of a browser (`t1`, `t2`, ...).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BrowserTab {
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub active: bool,
}

/// The last pointer action of whoever drives the page, in viewport pixels
/// (`vw` x `vh`). `seq` grows with every action.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BrowserPointer {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub vw: u32,
    #[serde(default)]
    pub vh: u32,
}

pub const MAX_BROWSER_TABS: usize = 8;

/// A provider refused sign-in in this browser (`signin_blocked`). The message
/// is the server's plain sentence for the owner.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SigninBlocked {
    pub provider: String,
    pub message: String,
    /// `needs_you` (the person can finish it) or `refused`; older servers
    /// send neither, which reads as refused.
    #[serde(default)]
    pub kind: Option<String>,
}

pub const MAX_BATCH_EVENTS: usize = 32;
pub const MAX_COPY_CHARS: usize = 20_000;
/// The largest file the page's file chooser is given.
pub const MAX_CHOOSER_BYTES: usize = 25 * 1024 * 1024;

/// The page size in CSS pixels and the device pixel ratio.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrowserViewport {
    pub width: u32,
    pub height: u32,
    #[serde(default = "one")]
    pub dpr: f64,
}

fn one() -> f64 {
    1.0
}

impl BrowserViewport {
    /// The server's starting size.
    pub const DEFAULT: Self = Self {
        width: 1280,
        height: 800,
        dpr: 1.0,
    };

    /// The nearest size the server accepts.
    pub fn clamped(width: f64, height: f64, dpr: f64) -> Self {
        let finite = |v: f64, or: f64| if v.is_finite() { v } else { or };
        Self {
            width: finite(width, 1280.0).round().clamp(320.0, 1920.0) as u32,
            height: finite(height, 800.0).round().clamp(240.0, 1200.0) as u32,
            dpr: finite(dpr, 1.0).clamp(1.0, 2.0),
        }
    }
}

/// A JavaScript dialog waiting for an answer.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BrowserDialog {
    pub id: String,
    /// `alert`, `confirm`, `prompt` or `beforeunload`.
    pub kind: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub default_prompt: Option<String>,
}

/// The page asks for a file.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BrowserFileChooser {
    #[serde(default)]
    pub mode: String,
}

/// A download the page started, waiting to be saved.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BrowserDownloadOffer {
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub mime: Option<String>,
}

/// Reply of `POST .../input/batch`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BrowserBatchAck {
    #[serde(default)]
    pub applied: u32,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub seq: u64,
}

/// `POST .../frames/config`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FramesConfig {
    pub q: u32,
    pub max_w: u32,
    pub every: u32,
}

/// Reply of `POST .../downloads/{offer}/save`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BrowserSavedDownload {
    pub artifact_hash: String,
    pub filename: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub bytes: u64,
}

/// The CSS cursor to show, if the server's value is a known cursor name.
/// Anything else is ignored, so page content never reaches a style attribute.
pub fn css_cursor(name: &str) -> Option<&'static str> {
    const CURSORS: &[&str] = &[
        "default",
        "pointer",
        "text",
        "vertical-text",
        "crosshair",
        "move",
        "grab",
        "grabbing",
        "wait",
        "progress",
        "help",
        "not-allowed",
        "no-drop",
        "context-menu",
        "cell",
        "copy",
        "alias",
        "col-resize",
        "row-resize",
        "n-resize",
        "e-resize",
        "s-resize",
        "w-resize",
        "ne-resize",
        "nw-resize",
        "se-resize",
        "sw-resize",
        "ew-resize",
        "ns-resize",
        "nesw-resize",
        "nwse-resize",
        "all-scroll",
        "zoom-in",
        "zoom-out",
        "none",
    ];
    CURSORS.iter().copied().find(|cursor| *cursor == name)
}

/// A dialog or download offer id, safe to put in a request.
fn valid_offer_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn valid_dialog(dialog: &BrowserDialog) -> bool {
    valid_offer_id(&dialog.id)
        && plain(&dialog.kind, 16, false)
        && dialog.message.len() <= 16_000
        && dialog
            .default_prompt
            .as_deref()
            .is_none_or(|v| v.len() <= 16_000)
}

pub(crate) fn valid_download_offer(offer: &BrowserDownloadOffer) -> bool {
    valid_offer_id(&offer.id)
        && !offer.filename.is_empty()
        && plain(&offer.filename, 256, false)
        && plain(&offer.host, 253, false)
        && offer.mime.as_deref().is_none_or(|v| plain(v, 128, false))
}

/// An `X-Filename` header value: header values are visible ASCII.
fn header_filename(name: &str) -> String {
    let clean: String = name
        .chars()
        .take(200)
        .map(|c| {
            if (c.is_ascii_graphic() && !matches!(c, '/' | '\\' | '"')) || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim();
    if clean.is_empty() || clean.chars().all(|c| c == '.') {
        "file".to_owned()
    } else {
        clean.to_owned()
    }
}

/// One monitored sign-in refusal helper (`GET /v1/browser/sessions` envelope).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SigninHelperStatus {
    pub provider: String,
    pub host: String,
    pub status: String,
}

/// One live (or idle) browser: `GET /v1/browser/sessions`. The session id is
/// the profile id.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BrowserSessionInfo {
    pub id: String,
    pub profile_name: String,
    pub active: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub controller: BrowserController,
    #[serde(default)]
    pub tabs: Vec<BrowserTab>,
    #[serde(default)]
    pub pointer: Option<BrowserPointer>,
    /// The bot that last drove this browser.
    #[serde(default)]
    pub bot: Option<String>,
    /// The conversation of that bot's last turn that used the browser.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// Set while the active tab shows a provider's sign-in refusal.
    #[serde(default)]
    pub signin_blocked: Option<SigninBlocked>,
    /// Seconds since the last bot or owner action.
    #[serde(default)]
    pub idle_secs: Option<u64>,
    /// Host of the last explicit navigation on this session.
    #[serde(default)]
    pub last_nav_host: Option<String>,
    // Live view (0.74.38); an older server sends none of these.
    #[serde(default)]
    pub loading: Option<bool>,
    #[serde(default)]
    pub viewport: Option<BrowserViewport>,
    #[serde(default)]
    pub dialog: Option<BrowserDialog>,
    #[serde(default)]
    pub file_chooser: Option<BrowserFileChooser>,
    #[serde(default)]
    pub download: Option<BrowserDownloadOffer>,
    #[serde(default)]
    pub cursor: Option<String>,
    pub updated_at: String,
}

/// Back, forward or reload on the active tab. Sent through the input route,
/// so it needs the user in control; the server checks where it lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum BrowserHistory {
    Back,
    Forward,
    Reload,
}

/// Result of `POST /v1/browser/autofill`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BrowserAutofillResult {
    #[serde(default)]
    pub filled: bool,
    #[serde(default, alias = "secret")]
    pub entry_name: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

impl BrowserSessionInfo {
    /// The dock's single-session view of this session.
    pub fn as_info(&self) -> BrowserInfo {
        BrowserInfo {
            active: self.active,
            url: self.url.clone(),
            title: self.title.clone(),
            controller: self.controller,
            updated_at: self.updated_at.clone(),
        }
    }
}

#[derive(Deserialize)]
struct SessionList {
    sessions: Vec<BrowserSessionInfo>,
    #[serde(default)]
    idle_timeout_secs: Option<u64>,
    /// 0.74.39: false disables the adaptive bot-driven cadence (kill switch).
    #[serde(default)]
    live_adaptive: Option<bool>,
    #[serde(default)]
    signin_helpers: Vec<SigninHelperStatus>,
}

/// `GET /v1/browser/sessions` body.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrowserSessionsList {
    pub sessions: Vec<BrowserSessionInfo>,
    pub idle_timeout_secs: Option<u64>,
    pub live_adaptive: Option<bool>,
    pub signin_helpers: Vec<SigninHelperStatus>,
}

#[derive(Deserialize)]
struct SessionClosedAck {
    closed: bool,
}

#[derive(Serialize)]
struct ProfileNameBody<'a> {
    name: &'a str,
}

#[derive(Serialize)]
struct TabOpenBody<'a> {
    url: &'a str,
}

/// A model choice for one bot. `None` on the update means "use the default".
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModelPick {
    pub provider: String,
    pub model: String,
}

/// Body of `PUT /v1/bots/{id}`. A field left `None` is not sent and the
/// server keeps the current value. `model` and `browser_profile` use a second
/// layer: `Some(None)` sends `null` ("use the default").
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct BotSettingsUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The bot's instructions: the server's `prompt` field.
    #[serde(rename = "prompt", skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Option<ModelPick>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<Option<String>>,
    /// A thinking level, or Some(None) to use the model's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Option<String>>,
    /// The bot's tool ids (the capability switches).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// When true, only listed tools and explicitly enabled packs are offered to this bot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_tools: Option<bool>,
    /// Always-loaded tool pack ids for this bot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packs: Option<Vec<String>>,
}

impl BotSettingsUpdate {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

fn plain(value: &str, max: usize, allow_newlines: bool) -> bool {
    value.chars().count() <= max
        && !value
            .chars()
            .any(|c| c.is_control() && !(allow_newlines && matches!(c, '\n' | '\r' | '\t')))
}

/// Check an update before it leaves the machine. The messages are shown
/// inline, so they are plain sentences.
pub fn validate_bot_settings(update: &BotSettingsUpdate) -> Result<(), ApiError> {
    if let Some(name) = &update.display_name {
        let name = name.trim();
        if name.is_empty() || !plain(name, MAX_BOT_NAME_CHARS, false) {
            return Err(ApiError::Validation(
                "Give the bot a name of up to 48 characters.",
            ));
        }
    }
    if let Some(text) = &update.description
        && !plain(text, MAX_BOT_SETTINGS_DESCRIPTION_CHARS, true)
    {
        return Err(ApiError::Validation(
            "The description can be up to 280 characters.",
        ));
    }
    if let Some(text) = &update.instructions
        && !plain(text, MAX_BOT_SETTINGS_INSTRUCTIONS_CHARS, true)
    {
        return Err(ApiError::Validation(
            "The instructions can be up to 96,000 characters.",
        ));
    }
    if let Some(Some(pick)) = &update.model
        && (!valid_provider_id(&pick.provider) || !valid_model_id(&pick.model))
    {
        return Err(ApiError::Validation("Pick a model from the list."));
    }
    if let Some(Some(profile)) = &update.browser_profile
        && !valid_profile_id(profile)
    {
        return Err(ApiError::Validation(
            "Pick a browser profile from the list.",
        ));
    }
    if let Some(tools) = &update.tools {
        validate_tool_edit(tools)?;
    }
    if let Some(packs) = &update.packs {
        if packs.len() > 32 {
            return Err(ApiError::Validation("Select at most 32 tool packs."));
        }
        let mut seen = HashSet::with_capacity(packs.len());
        for pack in packs {
            if !valid_pack_id(pack) {
                return Err(ApiError::Validation("A tool pack id is not valid."));
            }
            if !seen.insert(pack.as_str()) {
                return Err(ApiError::Validation("Each tool pack can be listed once."));
            }
        }
    }
    Ok(())
}

fn check_profile(profile: &BrowserProfile) -> Result<(), ApiError> {
    let ok = valid_profile_id(&profile.id)
        && valid_profile_name(&profile.name)
        && profile.bots.len() <= MAX_BOTS_PER_PROFILE
        && profile.bots.iter().all(|bot| valid_speaker(bot))
        && profile
            .created_at
            .as_deref()
            .is_none_or(|v| plain(v, 64, false))
        && profile
            .last_used_at
            .as_deref()
            .is_none_or(|v| plain(v, 64, false));
    if ok {
        Ok(())
    } else {
        Err(ApiError::InvalidResponse)
    }
}

fn check_session(session: &BrowserSessionInfo) -> Result<(), ApiError> {
    let ok = valid_profile_id(&session.id)
        && plain(&session.profile_name, 128, false)
        && !session.profile_name.is_empty()
        && session.url.as_deref().is_none_or(|v| plain(v, 2048, false))
        && session
            .title
            .as_deref()
            .is_none_or(|v| plain(v, 512, false))
        && session.tabs.len() <= MAX_BROWSER_TABS
        && session.tabs.iter().all(|tab| {
            valid_tab_id(&tab.id) && plain(&tab.url, 2048, false) && plain(&tab.title, 512, false)
        })
        && session.pointer.as_ref().is_none_or(|p| {
            p.x.is_finite()
                && p.y.is_finite()
                && p.vw <= 8192
                && p.vh <= 8192
                && p.action.len() <= 16
        })
        && session.bot.as_deref().is_none_or(valid_speaker)
        && session.conversation_id.as_deref().is_none_or(valid_id)
        && session.signin_blocked.as_ref().is_none_or(|block| {
            plain(&block.provider, 32, false)
                && plain(&block.message, 400, false)
                && block.kind.as_deref().is_none_or(|k| plain(k, 32, false))
        })
        && session.dialog.as_ref().is_none_or(valid_dialog)
        && session.download.as_ref().is_none_or(valid_download_offer)
        && session
            .file_chooser
            .as_ref()
            .is_none_or(|c| plain(&c.mode, 32, false))
        && session
            .cursor
            .as_deref()
            .is_none_or(|c| plain(c, 64, false))
        && session
            .last_nav_host
            .as_deref()
            .is_none_or(|host| plain(host, 253, false))
        && plain(&session.updated_at, 64, false);
    if ok {
        Ok(())
    } else {
        Err(ApiError::InvalidResponse)
    }
}

/// `t` and 1-6 digits, like the server.
pub fn valid_tab_id(id: &str) -> bool {
    id.strip_prefix('t')
        .is_some_and(|n| !n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()))
}

fn session_id(id: &str) -> Result<(), ApiError> {
    if valid_profile_id(id) {
        Ok(())
    } else {
        Err(ApiError::Validation("That browser is not valid."))
    }
}

fn profile_name_for_send(name: &str) -> Result<&str, ApiError> {
    let name = name.trim();
    if valid_profile_name(name) {
        Ok(name)
    } else {
        Err(ApiError::Validation(
            "Give the profile a name of up to 40 characters.",
        ))
    }
}

impl ApiClient {
    /// `GET /v1/browser/profiles`.
    pub fn browser_profiles(&self) -> Result<Vec<BrowserProfile>, ApiError> {
        let list: ProfileList =
            self.panel_json::<_, ()>(Method::GET, &["v1", "browser", "profiles"], None)?;
        if list.profiles.len() > MAX_BROWSER_PROFILES {
            return Err(ApiError::InvalidResponse);
        }
        list.profiles.iter().try_for_each(check_profile)?;
        Ok(list.profiles)
    }

    /// `POST /v1/browser/profiles`. The server derives the id from the name.
    pub fn browser_profile_create(&self, name: &str) -> Result<BrowserProfile, ApiError> {
        let name = profile_name_for_send(name)?;
        let profile: BrowserProfile = self.panel_json(
            Method::POST,
            &["v1", "browser", "profiles"],
            Some(&ProfileNameBody { name }),
        )?;
        check_profile(&profile)?;
        Ok(profile)
    }

    /// `PUT /v1/browser/profiles/{id}`: rename.
    pub fn browser_profile_rename(&self, id: &str, name: &str) -> Result<BrowserProfile, ApiError> {
        session_id(id)?;
        let name = profile_name_for_send(name)?;
        let profile: BrowserProfile = self.panel_json(
            Method::PUT,
            &["v1", "browser", "profiles", id],
            Some(&ProfileNameBody { name }),
        )?;
        check_profile(&profile)?;
        if profile.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(profile)
    }

    /// `DELETE /v1/browser/profiles/{id}`. The default profile is refused
    /// here and by the server (`409`).
    pub fn browser_profile_delete(&self, id: &str) -> Result<(), ApiError> {
        session_id(id)?;
        if id == DEFAULT_PROFILE {
            return Err(ApiError::Validation(
                "The default profile cannot be deleted.",
            ));
        }
        self.panel_json::<serde_json::Value, ()>(
            Method::DELETE,
            &["v1", "browser", "profiles", id],
            None,
        )?;
        Ok(())
    }

    /// `GET /v1/browser/sessions`.
    pub fn browser_sessions(&self) -> Result<BrowserSessionsList, ApiError> {
        let list: SessionList =
            self.panel_json::<_, ()>(Method::GET, &["v1", "browser", "sessions"], None)?;
        if list.sessions.len() > MAX_BROWSER_SESSIONS {
            return Err(ApiError::InvalidResponse);
        }
        list.sessions.iter().try_for_each(check_session)?;
        if let Some(secs) = list.idle_timeout_secs
            && !(30..=86_400).contains(&secs)
        {
            return Err(ApiError::InvalidResponse);
        }
        for helper in &list.signin_helpers {
            if !plain(&helper.provider, 32, false)
                || !plain(&helper.host, 253, false)
                || !plain(&helper.status, 200, false)
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(BrowserSessionsList {
            sessions: list.sessions,
            idle_timeout_secs: list.idle_timeout_secs,
            live_adaptive: list.live_adaptive,
            signin_helpers: list.signin_helpers,
        })
    }

    /// `GET /v1/browser/sessions/{id}/screenshot`: JPEG, same caps as the
    /// single-session route.
    pub fn browser_session_screenshot(&self, id: &str) -> Result<Vec<u8>, ApiError> {
        self.browser_session_screenshot_quality(id, 70)
    }

    /// Same, with `?q=` capping the starting JPEG quality (0.74.36): the live
    /// view asks for a smaller frame while the bot drives and the link is slow.
    pub fn browser_session_screenshot_quality(
        &self,
        id: &str,
        quality: u32,
    ) -> Result<Vec<u8>, ApiError> {
        session_id(id)?;
        self.fetch_screenshot_quality(&["v1", "browser", "sessions", id, "screenshot"], quality)
    }

    fn session_control(&self, id: &str, action: &str) -> Result<BrowserSessionInfo, ApiError> {
        session_id(id)?;
        let info: BrowserSessionInfo = self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "browser", "sessions", id, action],
            None,
        )?;
        check_session(&info)?;
        Ok(info)
    }

    /// `POST /v1/browser/sessions/{id}/open` (0.34.0): start the profile's
    /// browser on demand. A running browser is returned unchanged.
    pub fn browser_session_open(&self, id: &str) -> Result<BrowserSessionInfo, ApiError> {
        self.session_control(id, "open")
    }

    /// `POST /v1/browser/sessions/{id}/takeover`.
    pub fn browser_session_takeover(&self, id: &str) -> Result<BrowserSessionInfo, ApiError> {
        self.session_control(id, "takeover")
    }

    /// `POST /v1/browser/sessions/{id}/handback`.
    pub fn browser_session_handback(&self, id: &str) -> Result<BrowserSessionInfo, ApiError> {
        self.session_control(id, "handback")
    }

    /// `POST /v1/browser/sessions/{id}/tabs/{tab}/switch` (user in control).
    pub fn browser_tab_switch(&self, id: &str, tab: &str) -> Result<BrowserSessionInfo, ApiError> {
        self.tab_control(id, tab, "switch")
    }

    /// `POST /v1/browser/sessions/{id}/tabs/{tab}/close` (user in control).
    pub fn browser_tab_close(&self, id: &str, tab: &str) -> Result<BrowserSessionInfo, ApiError> {
        self.tab_control(id, tab, "close")
    }

    fn tab_control(
        &self,
        id: &str,
        tab: &str,
        action: &str,
    ) -> Result<BrowserSessionInfo, ApiError> {
        session_id(id)?;
        if !valid_tab_id(tab) {
            return Err(ApiError::Validation("That tab is not valid."));
        }
        let info: BrowserSessionInfo = self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "browser", "sessions", id, "tabs", tab, action],
            None,
        )?;
        check_session(&info)?;
        Ok(info)
    }

    /// `POST /v1/browser/sessions/{id}/tabs` `{"url"}`: a new active tab (user
    /// in control). Public http(s) only; the server checks the address again.
    pub fn browser_tab_open(&self, id: &str, url: &str) -> Result<BrowserSessionInfo, ApiError> {
        session_id(id)?;
        let plain_web = url.starts_with("https://") || url.starts_with("http://");
        if !plain_web || url.chars().count() > 2048 || url.chars().any(char::is_whitespace) {
            return Err(ApiError::Validation("That address is not valid."));
        }
        let info: BrowserSessionInfo = self.panel_json(
            Method::POST,
            &["v1", "browser", "sessions", id, "tabs"],
            Some(&TabOpenBody { url }),
        )?;
        check_session(&info)?;
        Ok(info)
    }

    /// Back, forward or reload on the active tab, through the input route
    /// (user in control).
    pub fn browser_session_history(
        &self,
        id: &str,
        action: BrowserHistory,
    ) -> Result<BrowserSessionInfo, ApiError> {
        session_id(id)?;
        let info: BrowserSessionInfo = self.panel_json(
            Method::POST,
            &["v1", "browser", "sessions", id, "input"],
            Some(&action),
        )?;
        check_session(&info)?;
        Ok(info)
    }

    /// `POST /v1/browser/sessions/{id}/input`, valid only while the user
    /// holds control.
    pub fn browser_session_input(
        &self,
        id: &str,
        input: &BrowserInput,
    ) -> Result<BrowserSessionInfo, ApiError> {
        session_id(id)?;
        validate_browser_input(input)?;
        let info: BrowserSessionInfo = self.panel_json(
            Method::POST,
            &["v1", "browser", "sessions", id, "input"],
            Some(input),
        )?;
        check_session(&info)?;
        Ok(info)
    }

    /// `POST .../input/batch` (0.74.38): pointer, wheel, key and text events
    /// in order. Navigation is not batched. A server without the route
    /// answers `404`, which comes back as `ApiError::Http(404)`.
    pub fn browser_input_batch(
        &self,
        id: &str,
        events: &[BrowserInput],
    ) -> Result<BrowserBatchAck, ApiError> {
        session_id(id)?;
        if events.is_empty() || events.len() > MAX_BATCH_EVENTS {
            return Err(ApiError::Validation("That browser input is not valid."));
        }
        for event in events {
            if matches!(event, BrowserInput::Navigate { .. }) {
                return Err(ApiError::Validation("That browser input is not valid."));
            }
            validate_browser_input(event)?;
        }
        #[derive(Serialize)]
        struct Body<'a> {
            events: &'a [BrowserInput],
        }
        self.panel_json(
            Method::POST,
            &["v1", "browser", "sessions", id, "input", "batch"],
            Some(&Body { events }),
        )
    }

    /// One POST of the live view whose reply body is not needed.
    fn browser_post<B: Serialize>(&self, route: &[&str], body: &B) -> Result<(), ApiError> {
        self.panel_exchange(Method::POST, route, Some(body))?;
        Ok(())
    }

    /// `POST .../viewport`: resize the page.
    pub fn browser_viewport(&self, id: &str, viewport: BrowserViewport) -> Result<(), ApiError> {
        session_id(id)?;
        let viewport = BrowserViewport::clamped(
            f64::from(viewport.width),
            f64::from(viewport.height),
            viewport.dpr,
        );
        self.browser_post(&["v1", "browser", "sessions", id, "viewport"], &viewport)
    }

    /// `POST .../frames/config`: change the running frame stream.
    pub fn browser_frames_config(&self, id: &str, config: FramesConfig) -> Result<(), ApiError> {
        session_id(id)?;
        self.browser_post(
            &["v1", "browser", "sessions", id, "frames", "config"],
            &config,
        )
    }

    /// `POST .../dialog`: accept or dismiss the open dialog.
    pub fn browser_dialog(
        &self,
        id: &str,
        dialog: &str,
        accept: bool,
        prompt_text: Option<&str>,
    ) -> Result<(), ApiError> {
        session_id(id)?;
        if !valid_offer_id(dialog) || prompt_text.is_some_and(|t| t.chars().count() > 2000) {
            return Err(ApiError::Validation("That answer is not valid."));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            accept: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            prompt_text: Option<&'a str>,
        }
        self.browser_post(
            &["v1", "browser", "sessions", id, "dialog"],
            &Body {
                id: dialog,
                accept,
                prompt_text,
            },
        )
    }

    /// `POST .../file-chooser`: give the page one file (raw body,
    /// `X-Filename`). A write: never replayed here.
    pub fn browser_file_chooser(
        &self,
        id: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<(), ApiError> {
        session_id(id)?;
        if bytes.is_empty() || bytes.len() > MAX_CHOOSER_BYTES {
            return Err(ApiError::Validation(
                "Pick a file between 1 byte and 25 MB.",
            ));
        }
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "browser", "sessions", id, "file-chooser"]);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header("X-Filename", header_filename(filename))
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let mut body = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        Err(rejection(status.as_u16(), &body).unwrap_or(ApiError::Http(status.as_u16())))
    }

    /// `POST .../file-chooser/cancel`.
    pub fn browser_file_chooser_cancel(&self, id: &str) -> Result<(), ApiError> {
        session_id(id)?;
        self.browser_post(
            &["v1", "browser", "sessions", id, "file-chooser", "cancel"],
            &serde_json::json!({}),
        )
    }

    /// `POST .../downloads/{offer}/save`: keep the offered download as an
    /// artifact.
    pub fn browser_download_save(
        &self,
        id: &str,
        offer: &str,
    ) -> Result<BrowserSavedDownload, ApiError> {
        session_id(id)?;
        if !valid_offer_id(offer) {
            return Err(ApiError::Validation("That download is not valid."));
        }
        self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "browser", "sessions", id, "downloads", offer, "save"],
            None,
        )
    }

    /// `POST .../copy`: the page's selected text.
    pub fn browser_copy(&self, id: &str) -> Result<String, ApiError> {
        session_id(id)?;
        #[derive(Deserialize)]
        struct Copied {
            #[serde(default)]
            text: String,
        }
        let copied: Copied = self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "browser", "sessions", id, "copy"],
            None,
        )?;
        if copied.text.chars().count() > MAX_COPY_CHARS {
            return Err(ApiError::TooLarge);
        }
        Ok(copied.text)
    }

    /// `POST /v1/browser/sessions/{id}/close`: whether a session was closed.
    pub fn browser_session_close(&self, id: &str) -> Result<bool, ApiError> {
        session_id(id)?;
        let ack: SessionClosedAck = self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "browser", "sessions", id, "close"],
            None,
        )?;
        Ok(ack.closed)
    }

    /// `POST /v1/browser/autofill`: fill matching Vault credentials into the
    /// active browser page.
    pub fn browser_autofill(&self, id: Option<&str>) -> Result<BrowserAutofillResult, ApiError> {
        if let Some(id) = id {
            session_id(id)?;
        }
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            profile: Option<&'a str>,
        }
        self.panel_json(
            Method::POST,
            &["v1", "browser", "autofill"],
            Some(&Body { profile: id }),
        )
    }

    /// `PUT /v1/bots/{id}`: name, description, instructions, model and
    /// browser profile in one write. A write: an unknown outcome is never
    /// replayed by the caller.
    pub fn update_bot(&self, id: &str, update: &BotSettingsUpdate) -> Result<(), ApiError> {
        if !valid_speaker(id) {
            return Err(ApiError::Validation("Bot id is not valid."));
        }
        validate_bot_settings(update)?;
        let mut body = update.clone();
        if let Some(name) = &mut body.display_name {
            *name = name.trim().to_owned();
        }
        self.panel_json::<serde_json::Value, _>(Method::PUT, &["v1", "bots", id], Some(&body))?;
        Ok(())
    }

    /// `DELETE /v1/bots/{id}`. The orchestrator is refused here and by the
    /// server.
    pub fn delete_bot(&self, id: &str) -> Result<(), ApiError> {
        if !valid_speaker(id) || id == "main" {
            return Err(ApiError::Validation("That bot can't be deleted."));
        }
        self.panel_json::<serde_json::Value, ()>(Method::DELETE, &["v1", "bots", id], None)?;
        Ok(())
    }
}

/// Whether a bot may be switched off or deleted: never the orchestrator.
pub fn can_remove_bot(id: &str, role: &str) -> bool {
    id != "main" && role != "orchestrator"
}

/// The profile a bot browses with: the one that lists it, else `default`.
pub fn profile_for_bot(profiles: &[BrowserProfile], bot: &str) -> String {
    profiles
        .iter()
        .find(|profile| profile.bots.iter().any(|b| b == bot))
        .map(|profile| profile.id.clone())
        .unwrap_or_else(|| DEFAULT_PROFILE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ids_and_names_follow_the_contract() {
        for ok in ["default", "work", "a", "0x", "my-shop-2", &"a".repeat(32)] {
            assert!(valid_profile_id(ok), "{ok}");
        }
        for bad in ["", "-a", "A", "a_b", "a b", "a/b", "..", &"a".repeat(33)] {
            assert!(!valid_profile_id(bad), "{bad}");
        }
        assert!(valid_profile_name("  Work logins "));
        assert!(!valid_profile_name("   "));
        assert!(!valid_profile_name("---"));
        assert!(!valid_profile_name("bad\nname"));
        assert!(!valid_profile_name(&"x".repeat(41)));
    }

    #[test]
    fn bot_settings_validation_gives_plain_sentences() {
        let ok = BotSettingsUpdate {
            display_name: Some(" Mia ".into()),
            description: Some("Books venues.\nChecks dates.".into()),
            instructions: Some("Be brief.\n\nAsk first.".into()),
            model: Some(Some(ModelPick {
                provider: "openai".into(),
                model: "gpt-x".into(),
            })),
            browser_profile: Some(Some("work".into())),
            thinking: Some(Some("high".into())),
            enabled: None,
            tools: Some(vec!["vault_list".into()]),
            ..BotSettingsUpdate::default()
        };
        assert!(validate_bot_settings(&ok).is_ok());
        // The orchestrator keeps `delegate` and other server-owned tools when
        // its abilities are edited (0.22: "Choose tools from the specialist
        // list" blocked every Save on Main).
        let main_tools = BotSettingsUpdate {
            tools: Some(vec![
                "delegate".into(),
                "tavily_search".into(),
                "local_list".into(),
            ]),
            ..BotSettingsUpdate::default()
        };
        assert!(validate_bot_settings(&main_tools).is_ok());
        let bad_tools = BotSettingsUpdate {
            tools: Some(vec!["Bad Tool".into(), "vault_list".into()]),
            ..BotSettingsUpdate::default()
        };
        assert!(validate_bot_settings(&bad_tools).is_err());
        let doubled = BotSettingsUpdate {
            tools: Some(vec!["vault_list".into(), "vault_list".into()]),
            ..BotSettingsUpdate::default()
        };
        assert!(validate_bot_settings(&doubled).is_err());
        // Every ability on at once still fits.
        let every: Vec<String> = crate::SPECIALIST_TOOLS
            .iter()
            .map(|tool| (*tool).to_owned())
            .chain(["delegate".to_owned()])
            .collect();
        let all_on = BotSettingsUpdate {
            tools: Some(every),
            ..BotSettingsUpdate::default()
        };
        assert!(validate_bot_settings(&all_on).is_ok());
        let bad_name = BotSettingsUpdate {
            display_name: Some("  ".into()),
            ..Default::default()
        };
        assert!(validate_bot_settings(&bad_name).is_err());
        let long_name = BotSettingsUpdate {
            display_name: Some("x".repeat(49)),
            ..Default::default()
        };
        assert!(validate_bot_settings(&long_name).is_err());
        let long_description = BotSettingsUpdate {
            description: Some("x".repeat(281)),
            ..Default::default()
        };
        assert!(validate_bot_settings(&long_description).is_err());
        let ctrl = BotSettingsUpdate {
            instructions: Some("a\u{0}b".into()),
            ..Default::default()
        };
        assert!(validate_bot_settings(&ctrl).is_err());
        let bad_model = BotSettingsUpdate {
            model: Some(Some(ModelPick {
                provider: "auto".into(),
                model: "m".into(),
            })),
            ..Default::default()
        };
        assert!(validate_bot_settings(&bad_model).is_err());
        let bad_profile = BotSettingsUpdate {
            browser_profile: Some(Some("../x".into())),
            ..Default::default()
        };
        assert!(validate_bot_settings(&bad_profile).is_err());
    }

    #[test]
    fn default_choices_travel_as_null_and_unchanged_fields_are_omitted() {
        let update = BotSettingsUpdate {
            model: Some(None),
            browser_profile: Some(None),
            ..Default::default()
        };
        let json = serde_json::to_value(&update).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"model": null, "browser_profile": null})
        );
        assert_eq!(
            serde_json::to_value(BotSettingsUpdate::default()).unwrap(),
            serde_json::json!({})
        );
        assert!(BotSettingsUpdate::default().is_empty());
        assert!(!update.is_empty());
        let named = BotSettingsUpdate {
            instructions: Some("Be brief.".into()),
            enabled: Some(false),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&named).unwrap(),
            serde_json::json!({"prompt": "Be brief.", "enabled": false})
        );
        assert!(can_remove_bot("scribe", "specialist"));
        assert!(!can_remove_bot("main", "orchestrator"));
    }

    #[test]
    fn sessions_and_profiles_parse_the_contract_shapes() {
        let list: SessionList = serde_json::from_str(
            r#"{"sessions":[{"id":"default","profile_name":"Default","active":true,
            "url":"https://example.com/","title":"Example","controller":"bot","bot":"main",
            "conversation_id":"dir:main","updated_at":"2026-11-06T10:00:00Z","extra":1}]}"#,
        )
        .unwrap();
        assert!(check_session(&list.sessions[0]).is_ok());
        assert_eq!(
            list.sessions[0].as_info().controller,
            BrowserController::Bot
        );
        let profiles: ProfileList = serde_json::from_str(
            r#"{"profiles":[{"id":"default","name":"Default","is_default":true,"bots":["main"],
            "created_at":"2026-11-01T00:00:00Z"}]}"#,
        )
        .unwrap();
        assert!(check_profile(&profiles.profiles[0]).is_ok());
        let mut bad = list.sessions[0].clone();
        bad.id = "../x".into();
        assert!(check_session(&bad).is_err());
        let mut bad = list.sessions[0].clone();
        bad.title = Some("a\nb".into());
        assert!(check_session(&bad).is_err());
    }

    /// A refused sign-in and the idle time ride along on the session; a
    /// session without them still parses.
    #[test]
    fn sessions_envelope_parses_console_fields() {
        let list: SessionList = serde_json::from_str(
            r#"{"sessions":[],"idle_timeout_secs":600,
            "signin_helpers":[{"provider":"google","host":"accounts.google.com","status":"Watching"}]}"#,
        )
        .unwrap();
        assert_eq!(list.idle_timeout_secs, Some(600));
        assert_eq!(list.signin_helpers.len(), 1);
        // 0.74.39: the adaptive kill switch is absent on an older server.
        assert_eq!(list.live_adaptive, None);
        let list: SessionList = serde_json::from_str(
            r#"{"sessions":[],"idle_timeout_secs":600,"live_adaptive":false,
            "signin_helpers":[]}"#,
        )
        .unwrap();
        assert_eq!(list.live_adaptive, Some(false));
    }

    #[test]
    fn signin_refusal_and_idle_time_parse_and_are_checked() {
        let list: SessionList = serde_json::from_str(
            r#"{"sessions":[{"id":"default","profile_name":"Default","active":true,
            "url":"https://accounts.google.com/v3/signin/rejected","controller":"bot",
            "tabs":[{"id":"t1","url":"https://accounts.google.com/v3/signin/rejected","title":"Sign in","active":true}],
            "signin_blocked":{"provider":"google","message":"Google refused sign-in."},
            "idle_secs":185,"updated_at":"2026-11-06T10:00:00Z"}]}"#,
        )
        .unwrap();
        let session = &list.sessions[0];
        assert!(check_session(session).is_ok());
        assert_eq!(session.idle_secs, Some(185));
        assert_eq!(session.signin_blocked.as_ref().unwrap().provider, "google");
        let mut bad = session.clone();
        bad.signin_blocked = Some(SigninBlocked {
            provider: "google".into(),
            message: "two
lines"
                .into(),
            kind: None,
        });
        assert!(check_session(&bad).is_err());
        let plain: SessionList = serde_json::from_str(
            r#"{"sessions":[{"id":"default","profile_name":"Default","active":false,
            "controller":"bot","updated_at":"2026-11-06T10:00:00Z"}]}"#,
        )
        .unwrap();
        assert_eq!(plain.sessions[0].idle_secs, None);
        assert!(plain.sessions[0].signin_blocked.is_none());
    }

    #[test]
    fn live_inputs_serialize_as_the_contract_shapes() {
        let json = |input: BrowserInput| serde_json::to_value(input).unwrap();
        assert_eq!(
            json(BrowserInput::click(1.0, 2.0)),
            serde_json::json!({"type":"click","x":1.0,"y":2.0})
        );
        assert_eq!(
            json(BrowserInput::Click {
                x: 1.0,
                y: 2.0,
                button: Some(MouseButton::Right),
                count: Some(2),
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
            }),
            serde_json::json!({"type":"click","x":1.0,"y":2.0,"button":"right","count":2,
                "modifiers":["ctrl","shift"]})
        );
        assert_eq!(
            json(BrowserInput::Mouse {
                action: MouseAction::Down,
                x: 0.0,
                y: 0.0,
                button: None,
                modifiers: Vec::new(),
            }),
            serde_json::json!({"type":"mouse","action":"down","x":0.0,"y":0.0})
        );
        assert_eq!(
            json(BrowserInput::Wheel {
                x: None,
                y: None,
                dx: 0.0,
                dy: -3.0,
            }),
            serde_json::json!({"type":"wheel","dx":0.0,"dy":-3.0})
        );
        for key in ["Enter", "F12", "Insert", "a", "/", "7", " "] {
            assert!(valid_browser_key(key), "{key}");
        }
        for key in ["", "F13", "ab", "é", "\n"] {
            assert!(!valid_browser_key(key), "{key}");
        }
        let mut bad = BrowserInput::click(1.0, 1.0);
        if let BrowserInput::Click { count, .. } = &mut bad {
            *count = Some(4);
        }
        assert!(validate_browser_input(&bad).is_err());
        let wide = BrowserInput::Wheel {
            x: None,
            y: None,
            dx: 5001.0,
            dy: 0.0,
        };
        assert!(validate_browser_input(&wide).is_err());
    }

    #[test]
    fn live_session_fields_parse_and_filenames_are_header_safe() {
        let info: BrowserSessionInfo = serde_json::from_str(
            r#"{"id":"default","profile_name":"Default","active":true,"controller":"user",
            "updated_at":"x","loading":false,"cursor":"pointer",
            "viewport":{"width":800,"height":600,"dpr":2},
            "dialog":{"id":"d1","kind":"prompt","message":"a\nb"},
            "file_chooser":{"mode":"selectSingle"},
            "download":{"id":"f1","filename":"a.pdf","host":"files.example","mime":"application/pdf"},
            "signin_blocked":{"provider":"x","message":"Finish it.","kind":"needs_you"}}"#,
        )
        .unwrap();
        assert!(check_session(&info).is_ok());
        let mut bad = info.clone();
        if let Some(offer) = bad.download.as_mut() {
            offer.id = "../x".into();
        }
        assert!(check_session(&bad).is_err());
        assert_eq!(header_filename("r\u{e9}sum\u{e9}\r\n.pdf"), "r_sum___.pdf");
        assert_eq!(header_filename("../.."), ".._..");
        assert_eq!(header_filename(".."), "file");
        assert_eq!(css_cursor("pointer"), Some("pointer"));
        assert_eq!(css_cursor("url(x), auto"), None);
    }

    #[test]
    fn history_bodies_are_the_input_route_shapes() {
        assert_eq!(
            serde_json::to_string(&BrowserHistory::Back).unwrap(),
            r#"{"type":"back"}"#
        );
        assert_eq!(
            serde_json::to_string(&BrowserHistory::Forward).unwrap(),
            r#"{"type":"forward"}"#
        );
        assert_eq!(
            serde_json::to_string(&BrowserHistory::Reload).unwrap(),
            r#"{"type":"reload"}"#
        );
    }

    /// The takeover/handback/input reply is parsed as a session: it must carry
    /// `id` and `profile_name` (the server once left them out, so "Take
    /// control" failed with an API error although the switch had happened).
    #[test]
    fn control_replies_parse_as_sessions_and_carry_tabs_and_pointer() {
        let reply = r#"{"active":true,"url":"https://example.com/","title":"Example",
            "controller":"user","updated_at":"2026-11-07T10:00:00Z","id":"default",
            "profile_name":"Default","tabs":[{"id":"t1","url":"https://example.com/",
            "title":"Example","active":true},{"id":"t2","url":"https://example.org/",
            "title":"Other","active":false}],
            "pointer":{"x":10.5,"y":20.0,"action":"click","seq":3,"vw":1280,"vh":800}}"#;
        let info: BrowserSessionInfo = serde_json::from_str(reply).unwrap();
        assert!(check_session(&info).is_ok());
        assert_eq!(info.controller, BrowserController::User);
        assert_eq!(info.tabs.len(), 2);
        assert!(info.tabs[0].active && !info.tabs[1].active);
        assert_eq!(info.pointer.as_ref().map(|p| p.seq), Some(3));
        // Older servers send neither tabs nor pointer.
        let old: BrowserSessionInfo = serde_json::from_str(
            r#"{"active":true,"controller":"bot","updated_at":"x","id":"default","profile_name":"Default"}"#,
        )
        .unwrap();
        assert!(old.tabs.is_empty() && old.pointer.is_none());
        // A reply without the session identity is exactly what broke Take control.
        assert!(
            serde_json::from_str::<BrowserSessionInfo>(
                r#"{"active":true,"controller":"user","updated_at":"x"}"#
            )
            .is_err()
        );
        let mut bad = info.clone();
        bad.tabs[0].id = "../x".into();
        assert!(check_session(&bad).is_err());
        assert!(valid_tab_id("t12") && !valid_tab_id("t") && !valid_tab_id("x1"));
    }

    #[test]
    fn a_bot_browses_with_the_profile_that_lists_it() {
        let profile = |id: &str, bots: &[&str]| BrowserProfile {
            id: id.into(),
            name: id.into(),
            is_default: id == "default",
            bots: bots.iter().map(|b| (*b).to_owned()).collect(),
            created_at: None,
            last_used_at: None,
        };
        let profiles = vec![profile("default", &["main"]), profile("work", &["analyst"])];
        assert_eq!(profile_for_bot(&profiles, "analyst"), "work");
        assert_eq!(profile_for_bot(&profiles, "main"), "default");
        assert_eq!(profile_for_bot(&profiles, "unknown"), "default");
        assert_eq!(profile_for_bot(&[], "main"), "default");
    }

    #[test]
    fn autofill_result_parses_server_secret_field() {
        let json = r#"{"filled":true,"secret":"acme-login","host":"acme.com","username_filled":true,"password_filled":true}"#;
        let res: BrowserAutofillResult = serde_json::from_str(json).unwrap();
        assert!(res.filled);
        assert_eq!(res.entry_name.as_deref(), Some("acme-login"));
        assert_eq!(res.message, None);
    }
}
