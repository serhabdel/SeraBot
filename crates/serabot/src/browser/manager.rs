//! Per-user browser sessions: the backend/launcher seams, the controller
//! state machine (bot or user), capacity, idle reaping and secret redaction.
//!
//! Everything is keyed by the acting user's id. There is no API that takes a
//! user id from the model or from a request body.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard, broadcast};
use zeroize::Zeroizing;

use super::accounts::AccountStatus;
use super::banners::BannerCandidate;
use super::outline::Outline;
use super::signin::{SigninBlock, signin_block_hint};
use crate::error::{Result, SeraError};
use url::Url;

pub const MAX_SECRETS_TRACKED: usize = 16;
/// Shortest piece of a secret that counts as leaking it.
const MIN_SECRET_PIECE: usize = 8;
/// Files and bytes one session keeps for the page's uploads.
pub const MAX_UPLOAD_FILES: usize = 20;
pub const MAX_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageInfo {
    pub url: String,
    pub title: String,
}

/// One tab of a session. `id` is a short stable label (`t1`, `t2`, ...).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TabInfo {
    pub id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
}

/// Where the bot (or the user) last moved/clicked, in viewport pixels
/// (`vw` x `vh`). `seq` grows with every action so a viewer can tell a new
/// click from the same one it already drew.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct Pointer {
    pub x: f64,
    pub y: f64,
    pub action: &'static str,
    pub seq: u64,
    pub vw: u32,
    pub vh: u32,
}

fn tabs_unsupported() -> SeraError {
    SeraError::Validation("this browser does not support tabs".into())
}

fn history_unsupported() -> SeraError {
    SeraError::Validation("this browser does not support back, forward or reload".into())
}

fn unsupported(what: &str) -> SeraError {
    SeraError::Validation(format!("this browser does not support {what}"))
}

/// What `browser_wait` can wait for on the page itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    /// `document.readyState === "complete"`.
    Load,
    /// Loaded, and no new resource requests for a moment.
    NetworkIdle,
}

/// Where a scroll ended, in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollState {
    pub x: f64,
    pub y: f64,
    /// Total scrollable height and the visible height.
    pub height: f64,
    pub view: f64,
}

/// A file the page offered for download or fetched from the session, read from
/// the browser's temp directory (already deleted) or streamed via CDP.
#[derive(Debug, Clone)]
pub struct Download {
    pub filename: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Page size in CSS pixels and the device pixel ratio.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub dpr: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            dpr: 1.0,
        }
    }
}

/// One raw pointer event; `Click` is a press and release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseAction {
    Move,
    Down,
    Up,
    Click,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    /// A move with no button held.
    None,
    #[default]
    Left,
    Middle,
    Right,
}

/// Modifier keys held during a mouse, wheel or key event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

impl Modifiers {
    /// The DevTools `modifiers` bit mask.
    pub fn bits(self) -> u8 {
        u8::from(self.alt)
            | u8::from(self.ctrl) << 1
            | u8::from(self.meta) << 2
            | u8::from(self.shift) << 3
    }
}

/// A JavaScript dialog waiting for an answer.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DialogInfo {
    pub id: String,
    /// Host of the page that opened it; empty when it has none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// `alert`, `confirm`, `prompt` or `beforeunload`.
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_prompt: Option<String>,
}

/// A download the page started. Its URL stays inside the backend.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DownloadOffer {
    pub id: String,
    pub filename: String,
    pub host: String,
    pub mime: String,
}

/// An open file chooser.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChooserInfo {
    /// `selectSingle` or `selectMultiple`.
    pub mode: String,
}

/// Everything the live view shows besides the frames.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LiveState {
    pub loading: bool,
    pub url: String,
    pub title: String,
    /// Label of the active tab.
    pub tab: String,
    /// Grows whenever the tab list changes.
    pub tabs_rev: u64,
    pub controller: Controller,
    /// CSS cursor under the pointer.
    pub cursor: String,
    pub viewport: Viewport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialog: Option<DialogInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_chooser: Option<ChooserInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<DownloadOffer>,
}

/// One live browser page. Implemented by the Chromium/CDP backend and by a
/// fake in tests.
#[async_trait]
pub trait BrowserBackend: Send + Sync {
    async fn navigate(&self, url: &str) -> Result<PageInfo>;
    /// Take a snapshot; the backend remembers its refs for `click_ref`/`type_ref`.
    async fn snapshot(&self) -> Result<(PageInfo, Outline)>;
    async fn click_ref(&self, reference: &str) -> Result<PageInfo>;
    async fn type_ref(&self, reference: &str, text: &str, submit: bool) -> Result<()>;
    async fn press(&self, key: &str) -> Result<()>;
    async fn click_at(&self, x: f64, y: f64) -> Result<()>;
    async fn insert_text(&self, text: &str) -> Result<()>;
    async fn scroll(&self, dy: f64) -> Result<()>;
    /// JPEG, at most 1280 px wide and 512 KiB.
    async fn screenshot_jpeg(&self) -> Result<Vec<u8>>;
    async fn info(&self) -> Result<PageInfo>;
    async fn is_alive(&self) -> bool;
    async fn shutdown(&self);
    /// Tabs of this browser, in opening order; empty when unsupported.
    async fn tabs(&self) -> Result<Vec<TabInfo>> {
        Ok(Vec::new())
    }
    /// Open `url` (already checked against the public-URL policy) in a new
    /// active tab.
    async fn open_tab(&self, _url: &str) -> Result<Vec<TabInfo>> {
        Err(tabs_unsupported())
    }
    async fn switch_tab(&self, _tab: &str) -> Result<()> {
        Err(tabs_unsupported())
    }
    /// The last tab cannot be closed; close the session instead.
    async fn close_tab(&self, _tab: &str) -> Result<()> {
        Err(tabs_unsupported())
    }
    /// Step through the active tab's history: -1 back, +1 forward. Fails when
    /// there is no entry that way. The caller checks the URL it lands on.
    async fn history_step(&self, _delta: i64) -> Result<PageInfo> {
        Err(history_unsupported())
    }
    async fn reload(&self) -> Result<PageInfo> {
        Err(history_unsupported())
    }
    /// The last pointer action, if any.
    fn pointer(&self) -> Option<Pointer> {
        None
    }
    /// Readable main text of the page (no refs), at most `max_chars`.
    async fn page_text(&self, _max_chars: usize) -> Result<String> {
        Err(unsupported("reading page text"))
    }
    /// Move the pointer over an element (after the actionability checks).
    async fn hover_ref(&self, _reference: &str) -> Result<()> {
        Err(unsupported("hover"))
    }
    /// Choose an option of a `<select>` by label or value; returns the label chosen.
    async fn select_ref(&self, _reference: &str, _option: &str) -> Result<String> {
        Err(unsupported("selecting options"))
    }
    /// Make a checkbox or switch checked or unchecked; returns the state it ended in.
    async fn set_checked(&self, _reference: &str, _checked: bool) -> Result<bool> {
        Err(unsupported("checkboxes"))
    }
    /// Scroll the page, or the element behind `reference`, by `dx`/`dy` pixels.
    async fn scroll_by(&self, _reference: Option<&str>, _dx: f64, _dy: f64) -> Result<ScrollState> {
        Err(unsupported("scrolling"))
    }
    /// Scroll an element into the middle of the view.
    async fn scroll_to_ref(&self, _reference: &str) -> Result<()> {
        Err(unsupported("scrolling"))
    }
    /// Set a file input to one file. The browser reads it later, so the caller
    /// keeps it for the session ([`Lease::stage_upload`]).
    async fn upload_ref(&self, _reference: &str, _path: &Path) -> Result<()> {
        Err(unsupported("file uploads"))
    }
    /// Wait for the page to load or go quiet; false when `timeout` ran out first.
    async fn wait_load_state(&self, _state: LoadState, _timeout: Duration) -> Result<bool> {
        Err(unsupported("waiting for the page to load"))
    }
    /// Click an element and wait for the download it starts (or fall back to
    /// fetching the navigated document/PDF); refuses files above `max_bytes`.
    async fn click_download(
        &self,
        _reference: &str,
        _timeout: Duration,
        _max_bytes: u64,
    ) -> Result<Download> {
        Err(unsupported("downloads"))
    }
    /// Fetch a specific public http(s) URL inside the browser session
    /// (preserving cookies) without rendering it as a page; refuses files
    /// above `max_bytes`.
    async fn download_url(
        &self,
        _url: &str,
        _timeout: Duration,
        _max_bytes: u64,
    ) -> Result<Download> {
        Err(unsupported("downloads"))
    }
    /// Save the active tab's document (for example an open PDF viewer tab)
    /// directly via the browser session; refuses files above `max_bytes`.
    async fn download_current(&self, _timeout: Duration, _max_bytes: u64) -> Result<Download> {
        Err(unsupported("downloads"))
    }
    /// Print the page to PDF, at most `max_bytes`.
    async fn print_pdf(&self, _max_bytes: usize) -> Result<Vec<u8>> {
        Err(unsupported("printing to PDF"))
    }
    /// Buttons inside consent banners on the active page.
    async fn banner_candidates(&self) -> Result<Vec<BannerCandidate>> {
        Ok(Vec::new())
    }
    /// Click candidate `index` of the last [`BrowserBackend::banner_candidates`].
    async fn click_banner(&self, _index: usize) -> Result<()> {
        Err(unsupported("consent banners"))
    }
    /// Skip images, media and fonts for the rest of this session.
    fn set_block_heavy(&self, _on: bool) {}
    /// `(domain, name)` pairs of the profile's cookies — never values. Used
    /// only to report which accounts are signed in (0.74.36).
    async fn cookie_names(&self) -> Result<Vec<(String, String)>> {
        Err(unsupported("reading cookie names"))
    }
    /// Start a server-side screencast and return the live JPEG frame stream
    /// (0.74.36). Frames are at most 1280 px wide and 512 KiB.
    async fn frames(&self) -> Result<tokio::sync::broadcast::Receiver<Vec<u8>>> {
        Err(unsupported("live frames"))
    }
    /// JPEG screenshot, at most `max_quality` (20..=90) as the starting
    /// quality. Defaults to the plain screenshot.
    async fn screenshot_jpeg_quality(&self, max_quality: u32) -> Result<Vec<u8>> {
        let _ = max_quality;
        self.screenshot_jpeg().await
    }
    /// A pointer event at viewport pixels; `count` is the click count.
    async fn mouse(
        &self,
        _action: MouseAction,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
        _mods: Modifiers,
    ) -> Result<()> {
        Err(unsupported("mouse input"))
    }
    /// A wheel event at viewport pixels.
    async fn wheel(&self, _x: f64, _y: f64, _dx: f64, _dy: f64, _mods: Modifiers) -> Result<()> {
        Err(unsupported("wheel input"))
    }
    /// Press one key with modifiers held.
    async fn press_chord(&self, _key: &str, _mods: Modifiers) -> Result<()> {
        Err(unsupported("key combinations"))
    }
    /// Resize the page; returns the viewport actually applied.
    async fn set_viewport(&self, _viewport: Viewport) -> Result<Viewport> {
        Err(unsupported("resizing the page"))
    }
    async fn viewport(&self) -> Result<Viewport> {
        Err(unsupported("reading the page size"))
    }
    async fn live_state(&self) -> Result<LiveState> {
        Err(unsupported("live state"))
    }
    /// Changes of [`BrowserBackend::live_state`] as they happen.
    async fn state_events(&self) -> Result<broadcast::Receiver<LiveState>> {
        Err(unsupported("live state"))
    }
    /// Who drives the session now, for [`LiveState::controller`].
    fn note_controller(&self, _controller: Controller) {}
    /// Screencast JPEG quality, maximum width and "every nth frame".
    async fn frames_config(&self, _quality: u32, _max_width: u32, _every_nth: u32) -> Result<()> {
        Err(unsupported("live frames"))
    }
    /// Keep dialog `id` open while its approval is pending (bounded).
    fn hold_dialog(&self, _id: &str) {}
    /// Whether a held dialog is open: such a session is not closed as idle.
    fn holding_dialog(&self) -> bool {
        false
    }
    /// Accept or dismiss the open dialog `id`; `text` answers a prompt.
    async fn answer_dialog(&self, _id: &str, _accept: bool, _text: Option<&str>) -> Result<()> {
        Err(unsupported("dialogs"))
    }
    /// Give the open file chooser one file, kept as for `upload_ref`.
    async fn chooser_set_file(&self, _path: &Path) -> Result<()> {
        Err(unsupported("file uploads"))
    }
    async fn chooser_cancel(&self) -> Result<()> {
        Err(unsupported("file uploads"))
    }
    /// The URL behind download offer `id`. Server-side only.
    async fn download_offer(&self, _id: &str) -> Result<String> {
        Err(unsupported("downloads"))
    }
    /// The selected text of the page, at most `max_chars`.
    async fn selection_text(&self, _max_chars: usize) -> Result<String> {
        Err(unsupported("reading the selection"))
    }
    /// Select the text of an element, or with `all` its whole content.
    async fn select_text_ref(&self, _reference: &str, _all: bool) -> Result<()> {
        Err(unsupported("selecting text"))
    }
    /// The CSS cursor at viewport pixels.
    async fn cursor_at(&self, _x: f64, _y: f64) -> Result<String> {
        Err(unsupported("reading the cursor"))
    }
    /// Image pixels per CSS pixel of the last screenshot.
    fn last_shot_scale(&self) -> f64 {
        1.0
    }
}

#[async_trait]
pub trait BrowserLauncher: Send + Sync {
    async fn launch(&self, user_id: &str, profile_id: &str) -> Result<Arc<dyn BrowserBackend>>;
}

/// Resolves a vault secret for typing. Production: `vault_providers::resolve_for_browser`.
#[async_trait]
pub trait SecretResolver: Send + Sync {
    /// Whether the entry may be typed into a page on `host`, without reading
    /// its value. Used to refuse before an approval is asked for.
    fn authorize(&self, user_id: &str, name: &str, field: &str, host: &str) -> Result<()>;

    /// Find a matching password entry name for `host` when no explicit
    /// `secret` name was given.
    fn find_for_host(&self, _user_id: &str, _host: &str) -> Result<Option<String>> {
        Ok(None)
    }

    /// The value to type. Fails closed on an unknown name or a host outside
    /// the entry's sites.
    async fn resolve(
        &self,
        user_id: &str,
        name: &str,
        field: &str,
        host: &str,
    ) -> Result<Zeroizing<String>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Controller {
    Bot,
    User,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowserInfo {
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub controller: Controller,
    pub updated_at: String,
    /// Open tabs (empty when the backend has none to report).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<TabInfo>,
    /// Last pointer action, for the live view overlay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer: Option<Pointer>,
    /// Bot that last drove this session (sessions API only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// Conversation of the last bot turn that used this session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// Seconds since the last bot or owner action (not since the last poll).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_secs: Option<u64>,
    /// Set while the active tab shows a sign-in refusal from a provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signin_blocked: Option<SigninBlock>,
    /// Host of the last explicit navigation (bot tool or owner input).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_nav_host: Option<String>,
}

/// Which bot (and conversation) is driving a session.
#[derive(Debug, Clone, Copy)]
pub struct Driver<'a> {
    pub bot: &'a str,
    pub conversation_id: Option<&'a str>,
}

type SessionKey = (String, String);

/// What was last seen about a profile's sign-ins. Kept in memory and outlives
/// the session, so a closed browser still tells where it was refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigninMemory {
    /// The last provider refusal page seen, and when.
    pub block: Option<(SigninBlock, DateTime<Utc>)>,
    /// The result of the last account check, and when.
    pub accounts: Option<(Vec<AccountStatus>, DateTime<Utc>)>,
}

fn key(user_id: &str, profile_id: &str) -> SessionKey {
    (user_id.to_owned(), profile_id.to_owned())
}

impl BrowserInfo {
    fn inactive() -> Self {
        Self {
            active: false,
            url: None,
            title: None,
            controller: Controller::Bot,
            updated_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            tabs: Vec::new(),
            pointer: None,
            bot: None,
            conversation_id: None,
            idle_secs: None,
            signin_blocked: None,
            last_nav_host: None,
        }
    }

    pub fn to_json(&self) -> Value {
        json!(self)
    }
}

struct SessionState {
    controller: Controller,
    last_used: Instant,
    updated_at: DateTime<Utc>,
    secrets: Vec<(String, Zeroizing<String>)>,
    bot: Option<String>,
    conversation_id: Option<String>,
    last_nav_host: Option<String>,
    uploads: Uploads,
}

/// Files handed to the page. Chromium reads them when the page does, so they
/// stay until the session is dropped.
#[derive(Default)]
struct Uploads {
    dir: Option<PathBuf>,
    /// `(path, bytes)` of each kept file.
    files: Vec<(PathBuf, u64)>,
    next: u64,
}

impl Drop for Uploads {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn create_owner_only_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Remove upload and download folders an earlier run left behind in
/// `<base>/.tmp/<user>`. Only for startup, before any browser runs.
pub fn clean_stale_temp(base: &Path) {
    let Ok(users) = std::fs::read_dir(base.join(".tmp")) else {
        return;
    };
    for user in users.flatten() {
        let Ok(entries) = std::fs::read_dir(user.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name.starts_with("ul-") || name.starts_with("dl-"))
                && let Err(error) = std::fs::remove_dir_all(entry.path())
            {
                tracing::warn!(%error, "browser: cannot remove a stale temp folder");
            }
        }
    }
}

/// The registrable host of a public http(s) navigation, without a `www.` prefix.
pub fn navigation_host(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return None,
    }
    parsed
        .host_str()
        .map(|host| host.trim_start_matches("www.").to_owned())
}

pub struct Session {
    backend: Arc<dyn BrowserBackend>,
    state: std::sync::Mutex<SessionState>,
    /// Serialises operations (bot tool calls and user input).
    op: Arc<Mutex<()>>,
}

impl Session {
    fn new(backend: Arc<dyn BrowserBackend>) -> Self {
        Self {
            backend,
            state: std::sync::Mutex::new(SessionState {
                controller: Controller::Bot,
                last_used: Instant::now(),
                updated_at: Utc::now(),
                secrets: Vec::new(),
                bot: None,
                conversation_id: None,
                last_nav_host: None,
                uploads: Uploads::default(),
            }),
            op: Arc::new(Mutex::new(())),
        }
    }

    fn note_navigation(&self, url: &str) {
        if let Some(host) = navigation_host(url) {
            self.with_state(|state| state.last_nav_host = Some(host));
        }
    }

    fn with_state<T>(&self, f: impl FnOnce(&mut SessionState) -> T) -> T {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }

    fn touch(&self) {
        self.with_state(|state| {
            state.last_used = Instant::now();
            state.updated_at = Utc::now();
        });
    }

    fn controller(&self) -> Controller {
        self.with_state(|state| state.controller)
    }
}

/// Exclusive access to a session for one operation.
pub struct Lease {
    session: Arc<Session>,
    _guard: OwnedMutexGuard<()>,
}

impl Lease {
    pub fn backend(&self) -> &Arc<dyn BrowserBackend> {
        &self.session.backend
    }

    /// Remember the host of an explicit navigation for the owner console.
    pub fn note_navigation(&self, url: &str) {
        self.session.note_navigation(url);
    }

    /// Keep a copy of a file for this session, under `root`, in an owner-only
    /// folder. At most [`MAX_UPLOAD_FILES`] files and [`MAX_UPLOAD_BYTES`].
    pub fn stage_upload(&self, root: &Path, filename: &str, bytes: &[u8]) -> Result<PathBuf> {
        let size = bytes.len() as u64;
        self.session.with_state(|state| {
            let uploads = &mut state.uploads;
            let used: u64 = uploads.files.iter().map(|(_, size)| size).sum();
            if uploads.files.len() >= MAX_UPLOAD_FILES
                || used.saturating_add(size) > MAX_UPLOAD_BYTES
            {
                return Err(SeraError::Validation(
                    "this browser session holds too many uploaded files; close the browser and open it again"
                        .into(),
                ));
            }
            let dir = uploads
                .dir
                .get_or_insert_with(|| root.join(format!("ul-{}", uuid::Uuid::new_v4().simple())))
                .clone();
            create_owner_only_dir(&dir)?;
            // A folder each, so an equal name never replaces an earlier file.
            uploads.next += 1;
            let folder = dir.join(uploads.next.to_string());
            create_owner_only_dir(&folder)?;
            let path = folder.join(filename);
            std::fs::write(&path, bytes)?;
            uploads.files.push((path.clone(), size));
            Ok(path)
        })
    }

    /// Drop a staged file the page did not take.
    pub fn discard_upload(&self, path: &Path) {
        self.session.with_state(|state| {
            state.uploads.files.retain(|(kept, _)| kept != path);
        });
        if let Some(folder) = path.parent() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }

    /// Whether `text` holds a piece (at least [`MIN_SECRET_PIECE`] characters)
    /// of a remembered secret.
    pub fn holds_secret_piece(&self, text: &str) -> bool {
        self.session.with_state(|state| {
            state.secrets.iter().any(|(_, value)| {
                let edges: Vec<usize> = value
                    .char_indices()
                    .map(|(at, _)| at)
                    .chain([value.len()])
                    .collect();
                edges
                    .windows(MIN_SECRET_PIECE + 1)
                    .any(|w| text.contains(&value[w[0]..w[MIN_SECRET_PIECE]]))
            })
        })
    }

    /// Remember a typed secret so it is scrubbed from later page text.
    pub fn remember_secret(&self, name: &str, value: &Zeroizing<String>) {
        if value.is_empty() {
            return;
        }
        self.session.with_state(|state| {
            state.secrets.retain(|(existing, _)| existing != name);
            if state.secrets.len() >= MAX_SECRETS_TRACKED {
                state.secrets.remove(0);
            }
            state
                .secrets
                .push((name.to_owned(), Zeroizing::new(value.to_string())));
        });
    }

    /// Replace every remembered secret value with `[vault:<name>]`.
    pub fn redact(&self, text: &str) -> String {
        self.session.with_state(|state| {
            let mut out = text.to_owned();
            for (name, value) in &state.secrets {
                if !value.is_empty() {
                    out = out.replace(value.as_str(), &format!("[vault:{name}]"));
                }
            }
            out
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.session.touch();
    }
}

fn user_in_control() -> SeraError {
    SeraError::Validation(
        "the user is in control of the browser right now; wait for them to hand it back".into(),
    )
}

pub struct BrowserManager {
    launcher: Arc<dyn BrowserLauncher>,
    max_sessions: usize,
    idle_timeout: Duration,
    sessions: Mutex<HashMap<SessionKey, Arc<Session>>>,
    launch_gate: Mutex<()>,
    /// Base of `<user_id>/<profile_id>` Chrome directories, when known.
    base_dir: Option<PathBuf>,
    signins: std::sync::Mutex<HashMap<SessionKey, SigninMemory>>,
}

impl BrowserManager {
    pub fn new(
        launcher: Arc<dyn BrowserLauncher>,
        max_sessions: usize,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            launcher,
            max_sessions: max_sessions.max(1),
            idle_timeout,
            sessions: Mutex::new(HashMap::new()),
            launch_gate: Mutex::new(()),
            base_dir: None,
            signins: Default::default(),
        }
    }

    /// Where profile directories live; needed to delete a profile's data.
    pub fn with_base_dir(mut self, base_dir: PathBuf) -> Self {
        self.base_dir = Some(base_dir);
        self
    }

    pub fn base_dir(&self) -> Option<&Path> {
        self.base_dir.as_deref()
    }

    /// The browser's own scratch space for uploads and downloads:
    /// `<base>/.tmp/<user>`. A dot cannot be part of a user id, so it never
    /// collides with a profile directory. Falls back to the system temp dir
    /// when no base is set (tests).
    pub fn temp_dir(&self, user_id: &str) -> Result<PathBuf> {
        if !crate::browser_profiles::valid_user_id(user_id) {
            return Err(SeraError::Validation("invalid user id".into()));
        }
        let root = match &self.base_dir {
            Some(base) => base.join(".tmp"),
            None => std::env::temp_dir().join("serabot-browser-tmp"),
        };
        Ok(root.join(user_id))
    }

    /// Forget a profile's saved logins: close its browser and delete the
    /// profile directory (cookies, local storage, everything Chrome kept).
    /// Only this user's profile is touched. Refused while the user drives the
    /// browser. Returns whether a profile directory existed.
    pub async fn forget_logins(&self, user_id: &str, profile_id: &str) -> Result<bool> {
        let base = self.base_dir.as_deref().ok_or_else(|| {
            SeraError::Config("saved logins live in the browser directory, which is not set".into())
        })?;
        let _gate = self.launch_gate.lock().await;
        if let Some(session) = self.existing(user_id, profile_id).await
            && session.controller() == Controller::User
        {
            return Err(user_in_control());
        }
        let removed = self.sessions.lock().await.remove(&key(user_id, profile_id));
        if let Some(session) = removed {
            session.backend.shutdown().await;
        }
        self.signins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key(user_id, profile_id));
        crate::browser_profiles::remove_profile_dir(base, user_id, profile_id)
    }

    async fn existing(&self, user_id: &str, profile_id: &str) -> Option<Arc<Session>> {
        self.sessions
            .lock()
            .await
            .get(&key(user_id, profile_id))
            .cloned()
    }

    async fn drop_dead(&self, user_id: &str, profile_id: &str, session: &Arc<Session>) {
        let mut map = self.sessions.lock().await;
        let k = key(user_id, profile_id);
        if map
            .get(&k)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            map.remove(&k);
        }
        drop(map);
        session.backend.shutdown().await;
    }

    async fn live_session(&self, user_id: &str, profile_id: &str) -> Option<Arc<Session>> {
        let session = self.existing(user_id, profile_id).await?;
        if session.backend.is_alive().await {
            Some(session)
        } else {
            self.drop_dead(user_id, profile_id, &session).await;
            None
        }
    }

    async fn launch(&self, user_id: &str, profile_id: &str) -> Result<Arc<Session>> {
        let _gate = self.launch_gate.lock().await;
        if let Some(session) = self.live_session(user_id, profile_id).await {
            return Ok(session);
        }
        self.reap_idle().await;
        if self.sessions.lock().await.len() >= self.max_sessions {
            return Err(SeraError::Validation(
                "browser capacity reached; try again when another session has closed".into(),
            ));
        }
        let backend = self.launcher.launch(user_id, profile_id).await?;
        let session = Arc::new(Session::new(backend));
        self.sessions
            .lock()
            .await
            .insert(key(user_id, profile_id), session.clone());
        Ok(session)
    }

    async fn lease(session: Arc<Session>) -> Lease {
        let guard = session.op.clone().lock_owned().await;
        session.touch();
        Lease {
            session,
            _guard: guard,
        }
    }

    /// Lease for a bot tool on one profile's session. `launch` creates a
    /// session when none exists (navigate only); fails while the user holds
    /// control. The driving bot and conversation are recorded on the session.
    pub async fn bot_lease(
        &self,
        user_id: &str,
        profile_id: &str,
        launch: bool,
        driver: Option<Driver<'_>>,
    ) -> Result<Lease> {
        let session = match self.live_session(user_id, profile_id).await {
            Some(session) => session,
            None if launch => self.launch(user_id, profile_id).await?,
            None => {
                return Err(SeraError::Validation(
                    "no browser session is open; call browser_navigate first".into(),
                ));
            }
        };
        if session.controller() == Controller::User {
            return Err(user_in_control());
        }
        let lease = Self::lease(session).await;
        // Control may have been taken while waiting for the operation lock.
        if lease.session.controller() == Controller::User {
            return Err(user_in_control());
        }
        if let Some(driver) = driver {
            lease.session.with_state(|state| {
                state.bot = Some(driver.bot.to_owned());
                state.conversation_id = driver.conversation_id.map(str::to_owned);
            });
        }
        Ok(lease)
    }

    /// Lease for owner input; only while the user holds control.
    /// Start the profile's browser if none is running. Used by the owner's
    /// Browser page; a running browser is returned unchanged.
    pub async fn open_session(&self, user_id: &str, profile_id: &str) -> Result<()> {
        self.launch(user_id, profile_id).await.map(|_| ())
    }

    pub async fn user_lease(&self, user_id: &str, profile_id: &str) -> Result<Lease> {
        let session = self
            .live_session(user_id, profile_id)
            .await
            .ok_or_else(|| SeraError::NotFound("no browser session".into()))?;
        let lease = Self::lease(session).await;
        if lease.session.controller() != Controller::User {
            return Err(SeraError::InvalidState(
                "take over the browser before sending input".into(),
            ));
        }
        Ok(lease)
    }

    async fn info_of(session: &Arc<Session>) -> BrowserInfo {
        let page = session.backend.info().await.unwrap_or_default();
        let (controller, updated_at, bot, conversation_id, idle, last_nav_host) = session
            .with_state(|state| {
                (
                    state.controller,
                    state.updated_at,
                    state.bot.clone(),
                    state.conversation_id.clone(),
                    state.last_used.elapsed().as_secs(),
                    state.last_nav_host.clone(),
                )
            });
        BrowserInfo {
            active: true,
            signin_blocked: signin_block_hint(&page.url),
            url: Some(page.url),
            title: Some(page.title),
            controller,
            updated_at: updated_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            tabs: session.backend.tabs().await.unwrap_or_default(),
            pointer: session.backend.pointer(),
            bot,
            conversation_id,
            idle_secs: Some(idle),
            last_nav_host,
        }
    }

    pub fn idle_timeout_secs(&self) -> u64 {
        self.idle_timeout.as_secs()
    }

    pub async fn info(&self, user_id: &str, profile_id: &str) -> BrowserInfo {
        match self.live_session(user_id, profile_id).await {
            Some(session) => {
                let info = Self::info_of(&session).await;
                self.remember_block(user_id, profile_id, info.signin_blocked);
                info
            }
            None => BrowserInfo::inactive(),
        }
    }

    fn with_signin<T>(
        &self,
        user_id: &str,
        profile_id: &str,
        f: impl FnOnce(&mut SigninMemory) -> T,
    ) -> T {
        let mut map = self
            .signins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(map.entry(key(user_id, profile_id)).or_default())
    }

    fn remember_block(&self, user_id: &str, profile_id: &str, block: Option<SigninBlock>) {
        if let Some(block) = block {
            self.with_signin(user_id, profile_id, |memory| {
                memory.block = Some((block, Utc::now()));
            });
        }
    }

    /// Remember `url` if it is a provider's sign-in refusal page.
    pub fn note_signin_url(&self, user_id: &str, profile_id: &str, url: &str) {
        self.remember_block(user_id, profile_id, signin_block_hint(url));
    }

    /// The remembered refusal and account check of one user's profile.
    pub fn last_block(&self, user_id: &str, profile_id: &str) -> Option<SigninMemory> {
        self.signins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&key(user_id, profile_id))
            .cloned()
    }

    /// Live sessions of one user: `(profile id, info)`. Never lists another
    /// user's sessions.
    pub async fn user_sessions(&self, user_id: &str) -> Vec<(String, BrowserInfo)> {
        let profiles: Vec<String> = self
            .sessions
            .lock()
            .await
            .keys()
            .filter(|(user, _)| user == user_id)
            .map(|(_, profile)| profile.clone())
            .collect();
        let mut out = Vec::new();
        for profile in profiles {
            if let Some(session) = self.live_session(user_id, &profile).await {
                let info = Self::info_of(&session).await;
                self.remember_block(user_id, &profile, info.signin_blocked);
                out.push((profile, info));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub async fn screenshot(&self, user_id: &str, profile_id: &str) -> Result<Vec<u8>> {
        self.screenshot_quality(user_id, profile_id, 70).await
    }

    /// Screenshot with `max_quality` as the starting JPEG quality (20..=90),
    /// so the owner view can trade size for speed over a slow link.
    pub async fn screenshot_quality(
        &self,
        user_id: &str,
        profile_id: &str,
        max_quality: u32,
    ) -> Result<Vec<u8>> {
        let session = self
            .live_session(user_id, profile_id)
            .await
            .ok_or_else(|| SeraError::NotFound("no browser session".into()))?;
        session
            .backend
            .screenshot_jpeg_quality(max_quality.clamp(20, 90))
            .await
    }

    /// Which accounts this profile is signed into, from cookie names only
    /// (never values). Read-only; no controller change.
    pub async fn account_status(
        &self,
        user_id: &str,
        profile_id: &str,
    ) -> Result<Vec<AccountStatus>> {
        let session = self
            .live_session(user_id, profile_id)
            .await
            .ok_or_else(|| SeraError::NotFound("no browser session".into()))?;
        let cookies = session.backend.cookie_names().await?;
        let statuses = super::accounts::account_statuses(&cookies);
        self.with_signin(user_id, profile_id, |memory| {
            memory.accounts = Some((statuses.clone(), Utc::now()));
        });
        Ok(statuses)
    }

    /// Live frame stream of this profile's active tab (server-side
    /// screencast): each item is the JSON of
    /// [`super::chromium::live::FramePayload`]. Read-only; no controller change.
    pub async fn frames(
        &self,
        user_id: &str,
        profile_id: &str,
    ) -> Result<tokio::sync::broadcast::Receiver<Vec<u8>>> {
        let session = self
            .live_session(user_id, profile_id)
            .await
            .ok_or_else(|| SeraError::NotFound("no browser session".into()))?;
        session.backend.frames().await
    }

    async fn required(&self, user_id: &str, profile_id: &str) -> Result<Arc<Session>> {
        self.live_session(user_id, profile_id)
            .await
            .ok_or_else(|| SeraError::NotFound("no browser session".into()))
    }

    /// The page size. Waits for the running operation; either side may ask.
    pub async fn viewport(&self, user_id: &str, profile_id: &str) -> Result<Viewport> {
        let session = self.required(user_id, profile_id).await?;
        let _guard = session.op.lock().await;
        session.backend.viewport().await
    }

    /// Resize the page between operations, whoever is in control. Does not
    /// count as activity for idle reaping.
    pub async fn set_viewport(
        &self,
        user_id: &str,
        profile_id: &str,
        viewport: Viewport,
    ) -> Result<Viewport> {
        let session = self.required(user_id, profile_id).await?;
        let _guard = session.op.lock().await;
        session.backend.set_viewport(viewport).await
    }

    /// Current live view state. Read-only; no controller change.
    pub async fn live_state(&self, user_id: &str, profile_id: &str) -> Result<LiveState> {
        let session = self.required(user_id, profile_id).await?;
        let mut state = session.backend.live_state().await?;
        state.controller = session.controller();
        self.note_signin_url(user_id, profile_id, &state.url);
        Ok(state)
    }

    /// Live view state changes of this profile. Read-only; no controller change.
    pub async fn state_stream(
        &self,
        user_id: &str,
        profile_id: &str,
    ) -> Result<broadcast::Receiver<LiveState>> {
        let session = self.required(user_id, profile_id).await?;
        session.backend.state_events().await
    }

    pub async fn set_controller(
        &self,
        user_id: &str,
        profile_id: &str,
        controller: Controller,
    ) -> Result<()> {
        let session = self
            .live_session(user_id, profile_id)
            .await
            .ok_or_else(|| SeraError::NotFound("no browser session".into()))?;
        session.with_state(|state| {
            state.controller = controller;
            state.last_used = Instant::now();
            state.updated_at = Utc::now();
        });
        session.backend.note_controller(controller);
        Ok(())
    }

    /// Close one profile's session. Returns whether one existed.
    pub async fn close(&self, user_id: &str, profile_id: &str) -> bool {
        let removed = self.sessions.lock().await.remove(&key(user_id, profile_id));
        match removed {
            Some(session) => {
                session.backend.shutdown().await;
                true
            }
            None => false,
        }
    }

    pub async fn close_all(&self) {
        let drained: Vec<_> = self.sessions.lock().await.drain().collect();
        for (_, session) in drained {
            session.backend.shutdown().await;
        }
    }

    /// Close sessions idle for longer than the configured timeout.
    pub async fn reap_idle(&self) -> usize {
        let expired: Vec<Arc<Session>> = {
            let mut map = self.sessions.lock().await;
            let stale: Vec<SessionKey> = map
                .iter()
                .filter(|(_, session)| {
                    !session.backend.holding_dialog()
                        && session
                            .with_state(|state| state.last_used.elapsed() >= self.idle_timeout)
                })
                .map(|(k, _)| k.clone())
                .collect();
            stale.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        let count = expired.len();
        for session in expired {
            session.backend.shutdown().await;
        }
        count
    }

    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    /// Background reaper; stops when `shutdown` fires and closes everything.
    pub fn spawn_reaper(
        self: &Arc<Self>,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let manager = self.clone();
        tokio::spawn(async move {
            let period =
                Duration::from_secs(30).min(manager.idle_timeout.max(Duration::from_secs(1)));
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(period) => {
                        manager.reap_idle().await;
                    }
                }
            }
            manager.close_all().await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{FakeLauncher, manager_with};
    use super::*;

    const D: &str = "default";

    #[tokio::test]
    async fn bot_lease_requires_launch_and_is_per_user() {
        let (manager, launcher) = manager_with(4, Duration::from_secs(600));
        assert!(manager.bot_lease("alice", D, false, None).await.is_err());
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        drop(manager.bot_lease("bob", D, true, None).await.unwrap());
        assert_eq!(launcher.launches(), vec!["alice", "bob"]);
        assert!(manager.info("alice", D).await.active);
        assert!(!manager.info("carol", D).await.active);
        assert!(manager.close("alice", D).await);
        assert!(!manager.info("alice", D).await.active);
        assert!(manager.info("bob", D).await.active);
    }

    #[tokio::test]
    async fn controller_state_machine() {
        let (manager, _) = manager_with(4, Duration::from_secs(600));
        assert!(
            manager
                .set_controller("alice", D, Controller::User)
                .await
                .is_err()
        );
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        // User input is refused until takeover.
        assert!(manager.user_lease("alice", D).await.is_err());
        manager
            .set_controller("alice", D, Controller::User)
            .await
            .unwrap();
        assert_eq!(manager.info("alice", D).await.controller, Controller::User);
        let err = manager
            .bot_lease("alice", D, true, None)
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("user is in control"), "{err}");
        drop(manager.user_lease("alice", D).await.unwrap());
        // Another user is unaffected.
        drop(manager.bot_lease("bob", D, true, None).await.unwrap());
        assert!(manager.user_lease("bob", D).await.is_err());
        manager
            .set_controller("alice", D, Controller::Bot)
            .await
            .unwrap();
        drop(manager.bot_lease("alice", D, false, None).await.unwrap());
        assert!(manager.user_lease("alice", D).await.is_err());
    }

    #[tokio::test]
    async fn capacity_and_idle_reaping() {
        let (manager, launcher) = manager_with(1, Duration::from_millis(50));
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        let err = manager.bot_lease("bob", D, true, None).await.err().unwrap();
        assert!(err.to_string().contains("capacity"), "{err}");
        tokio::time::sleep(Duration::from_millis(80)).await;
        // The idle session is reaped to make room.
        drop(manager.bot_lease("bob", D, true, None).await.unwrap());
        assert_eq!(launcher.shutdowns(), 1);
        assert_eq!(manager.session_count().await, 1);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(manager.reap_idle().await, 1);
        assert_eq!(manager.session_count().await, 0);
    }

    #[test]
    fn navigation_host_strips_www_and_refuses_non_http() {
        assert_eq!(
            navigation_host("https://www.example.com/path"),
            Some("example.com".into())
        );
        assert_eq!(navigation_host("about:blank"), None);
        assert_eq!(navigation_host("not a url"), None);
    }

    #[tokio::test]
    async fn navigation_host_is_recorded_on_bot_navigate() {
        let (manager, _) = manager_with(4, Duration::from_secs(600));
        let lease = manager.bot_lease("alice", D, true, None).await.unwrap();
        lease
            .backend()
            .navigate("https://shop.example/items")
            .await
            .unwrap();
        lease.note_navigation("https://shop.example/items");
        drop(lease);
        let info = manager.info("alice", D).await;
        assert_eq!(info.last_nav_host.as_deref(), Some("shop.example"));
    }

    #[tokio::test]
    async fn dead_backend_is_replaced() {
        let (manager, launcher) = manager_with(2, Duration::from_secs(600));
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        launcher.kill_all();
        assert!(!manager.info("alice", D).await.active);
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        assert_eq!(launcher.launches().len(), 2);
    }

    #[tokio::test]
    async fn secrets_are_redacted_from_later_text() {
        let (manager, _) = manager_with(2, Duration::from_secs(600));
        let lease = manager.bot_lease("alice", D, true, None).await.unwrap();
        lease.remember_secret("bank", &Zeroizing::new("hunter2-pass".to_owned()));
        assert_eq!(
            lease.redact("field value=\"hunter2-pass\" and hunter2-pass"),
            "field value=\"[vault:bank]\" and [vault:bank]"
        );
        assert_eq!(lease.redact("nothing here"), "nothing here");
    }

    #[tokio::test]
    async fn live_view_wrappers_are_per_user_and_ignore_the_controller() {
        let (manager, launcher) = manager_with(4, Duration::from_secs(600));
        assert!(manager.viewport("alice", D).await.is_err());
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        assert!(manager.state_stream("bob", D).await.is_err());
        let mut events = manager.state_stream("alice", D).await.unwrap();
        let wide = Viewport {
            width: 1600,
            height: 900,
            dpr: 2.0,
        };
        assert_eq!(manager.set_viewport("alice", D, wide).await.unwrap(), wide);
        assert_eq!(events.recv().await.unwrap().viewport, wide);
        manager
            .set_controller("alice", D, Controller::User)
            .await
            .unwrap();
        assert_eq!(events.recv().await.unwrap().controller, Controller::User);
        assert_eq!(manager.viewport("alice", D).await.unwrap(), wide);
        let state = manager.live_state("alice", D).await.unwrap();
        assert_eq!(state.controller, Controller::User);
        assert_eq!(state.tab, "t1");
        assert!(
            launcher
                .calls_for("alice")
                .contains(&"set_viewport 1600x900@2".to_owned())
        );
    }

    #[tokio::test]
    async fn fake_dialog_chooser_and_download_offer_are_answered_once() {
        let (manager, launcher) = manager_with(4, Duration::from_secs(600));
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        launcher.set_dialog(
            "alice",
            DialogInfo {
                id: "d1".into(),
                host: String::new(),
                kind: "confirm".into(),
                message: "Sure?".into(),
                default_prompt: None,
            },
        );
        launcher.set_file_chooser(
            "alice",
            ChooserInfo {
                mode: "selectSingle".into(),
            },
        );
        launcher.set_download_offer(
            "alice",
            DownloadOffer {
                id: "f1".into(),
                filename: "a.pdf".into(),
                host: "files.example".into(),
                mime: "application/pdf".into(),
            },
            "https://files.example/a.pdf",
        );
        let lease = manager.bot_lease("alice", D, false, None).await.unwrap();
        let backend = lease.backend();
        assert!(backend.answer_dialog("other", true, None).await.is_err());
        backend.answer_dialog("d1", true, None).await.unwrap();
        assert!(backend.answer_dialog("d1", true, None).await.is_err());
        backend.chooser_cancel().await.unwrap();
        assert!(backend.chooser_cancel().await.is_err());
        assert_eq!(
            backend.download_offer("f1").await.unwrap(),
            "https://files.example/a.pdf"
        );
        assert!(backend.download_offer("f2").await.is_err());
        let state = backend.live_state().await.unwrap();
        assert!(state.dialog.is_none() && state.file_chooser.is_none());
    }

    #[tokio::test]
    async fn signin_memory_is_per_user_and_outlives_the_session() {
        let (manager, launcher) = manager_with(4, Duration::from_secs(600));
        drop(manager.bot_lease("alice", D, true, None).await.unwrap());
        assert!(manager.last_block("alice", D).is_none());
        launcher.navigate_user("alice", "https://accounts.google.com/signin/rejected");
        manager.info("alice", D).await;
        manager.account_status("alice", D).await.unwrap();
        manager.close("alice", D).await;
        let memory = manager.last_block("alice", D).unwrap();
        assert_eq!(memory.block.unwrap().0.provider, "google");
        assert!(memory.accounts.is_some());
        assert!(manager.last_block("bob", D).is_none());
    }

    #[test]
    fn modifier_bits_match_devtools() {
        let mods = Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(mods.bits(), 10);
    }

    #[test]
    fn launcher_type_is_usable() {
        let _ = FakeLauncher::default();
    }
}
