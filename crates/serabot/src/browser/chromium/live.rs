//! The live view of the Chromium backend (0.74.38): page state, the
//! screencast, held JavaScript dialogs, the intercepted file chooser and
//! download offers.
//!
//! CDP used here: `Page.startScreencast` / `stopScreencast` /
//! `screencastFrameAck`, `Page.handleJavaScriptDialog`,
//! `DOM.setFileInputFiles`, `Emulation.setDeviceMetricsOverride`,
//! `Runtime.evaluate` and the `Page.*` / `Target.*` events that carry them.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

use super::actions::clean_download_name;
use super::{MAX_SCREENSHOT_BYTES, SharedTabs, browser_error, lock_tabs};
use crate::browser::cdp::{CdpConnection, CdpEvent};
use crate::browser::guard::validate_navigation_url;
use crate::browser::manager::{
    ChooserInfo, Controller, DialogInfo, DownloadOffer, LiveState, Viewport,
};
use crate::error::{Result, SeraError};
use crate::util::{mime_for_filename, truncate_chars};

/// Longest wait for a page command that a busy or blocked page may never answer.
const SHORT_CALL: Duration = Duration::from_secs(3);
/// How long a dialog waits for an answer, by who drives.
const USER_DIALOG_LIMIT: Duration = Duration::from_secs(60);
const BOT_DIALOG_LIMIT: Duration = Duration::from_secs(60);
/// How long a dialog an approval was asked for is held. No longer than the
/// shortest approval expiry (one hour).
const APPROVAL_DIALOG_LIMIT: Duration = Duration::from_secs(60 * 60);
const EXPIRY_POLL: Duration = Duration::from_millis(500);
/// How often a running screencast is checked for subscribers.
const SUBSCRIBER_POLL: Duration = Duration::from_millis(500);
const CURSOR_EVERY: Duration = Duration::from_millis(100);
const MIN_QUALITY: u32 = 20;
const BOT_MIN_WIDTH: u32 = 800;

/// One event of [`crate::browser::manager::BrowserBackend::frames`]: the
/// channel's bytes are this struct as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FramePayload {
    pub seq: u64,
    /// Label of the tab the picture shows.
    pub tab: String,
    /// Page size in CSS pixels; the picture itself may be smaller or larger.
    pub w: u32,
    pub h: u32,
    pub dpr: f64,
    /// Base64 JPEG.
    pub jpeg: String,
}

/// The nearest viewport the browser may use. A bot needs a desktop-wide page.
pub fn clamp_viewport(wanted: Viewport, controller: Controller) -> Viewport {
    let min_width = if controller == Controller::Bot {
        BOT_MIN_WIDTH
    } else {
        320
    };
    let width = wanted.width.clamp(min_width, 1920);
    let height = wanted.height.clamp(240, 1200);
    let dpr = if wanted.dpr.is_finite() {
        wanted.dpr.clamp(1.0, 2.0)
    } else {
        1.0
    };
    Viewport {
        width,
        height,
        dpr: dpr
            .min(2560.0 / f64::from(width))
            .min(1600.0 / f64::from(height)),
    }
}

pub(super) fn metrics(viewport: Viewport) -> Value {
    json!({"width": viewport.width, "height": viewport.height, "deviceScaleFactor": viewport.dpr, "mobile": false})
}

const CURSORS: &[&str] = &[
    "default",
    "pointer",
    "text",
    "move",
    "grab",
    "grabbing",
    "not-allowed",
    "wait",
    "progress",
    "crosshair",
    "help",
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
];

/// The page's cursor value reduced to a known keyword. Custom images give their
/// fallback keyword; anything else is `default`.
pub fn allowed_cursor(raw: &str) -> &'static str {
    let last = raw.rsplit(',').next().unwrap_or("").trim();
    CURSORS
        .iter()
        .find(|known| **known == last)
        .copied()
        .unwrap_or("default")
}

fn cursor_js(x: f64, y: f64) -> String {
    format!(
        "(() => {{ const e = document.elementFromPoint({x}, {y}); if (!e) return 'default'; const c = getComputedStyle(e).cursor; if (c !== 'auto') return c; return e.isContentEditable || e.tagName === 'TEXTAREA' || (e.tagName === 'INPUT' && !['button','submit','reset','checkbox','radio','range','color','file','image'].includes(e.type)) ? 'text' : 'default'; }})()"
    )
}

fn dialog_open(id: &str) -> SeraError {
    SeraError::InvalidState(format!(
        "the page is showing a dialog (dialog_id \"{id}\"); it must be answered with browser_dialog (or be dismissed) first"
    ))
}

#[derive(Debug, Clone, Default)]
struct PageLive {
    url: String,
    title: String,
    loading: bool,
}

struct HeldDialog {
    info: DialogInfo,
    session_id: String,
    opened: Instant,
    /// An approval to answer it was asked for.
    held: bool,
}

struct Chooser {
    info: ChooserInfo,
    session_id: String,
    backend_node_id: i64,
}

struct Cast {
    /// The session streaming now.
    session: Option<String>,
    /// Quality asked for, and the one in use after oversized frames.
    quality: u32,
    current: u32,
    max_width: u32,
    every_nth: u32,
    seq: u64,
    last: Option<Vec<u8>>,
}

pub(super) struct Inner {
    pub viewport: Viewport,
    pub controller: Controller,
    /// Mouse buttons held down (DevTools `buttons` mask).
    pub buttons: u8,
    pub shot_scale: f64,
    cursor: String,
    cursor_probed: Option<Instant>,
    /// By target id.
    pages: HashMap<String, PageLive>,
    dialogs: Vec<HeldDialog>,
    chooser: Option<Chooser>,
    /// The offered download and its URL, which never leaves the backend.
    download: Option<(DownloadOffer, String)>,
    cast: Cast,
    tabs_rev: u64,
    tab_list: Vec<(String, String, String, bool)>,
    published: Option<LiveState>,
}

pub(super) struct Live {
    cdp: Arc<CdpConnection>,
    tabs: SharedTabs,
    inner: std::sync::Mutex<Inner>,
    pub frames: broadcast::Sender<Vec<u8>>,
    pub states: broadcast::Sender<LiveState>,
    /// Grows when a dialog opens or closes.
    dialog_changes: watch::Sender<u64>,
    cast_gate: tokio::sync::Mutex<()>,
    watching: AtomicBool,
    /// A bot download is running: its events are not offers.
    pub bot_download: AtomicBool,
}

impl Live {
    pub fn new(cdp: Arc<CdpConnection>, tabs: SharedTabs) -> Arc<Self> {
        let viewport = Viewport::default();
        Arc::new(Self {
            cdp,
            tabs,
            inner: std::sync::Mutex::new(Inner {
                viewport,
                controller: Controller::Bot,
                buttons: 0,
                shot_scale: 1.0,
                cursor: "default".into(),
                cursor_probed: None,
                pages: HashMap::new(),
                dialogs: Vec::new(),
                chooser: None,
                download: None,
                cast: Cast {
                    session: None,
                    quality: 60,
                    current: 60,
                    max_width: viewport.width,
                    every_nth: 1,
                    seq: 0,
                    last: None,
                },
                tabs_rev: 0,
                tab_list: Vec::new(),
                published: None,
            }),
            frames: broadcast::channel(4).0,
            states: broadcast::channel(32).0,
            dialog_changes: watch::channel(0).0,
            cast_gate: Default::default(),
            watching: AtomicBool::new(false),
            bot_download: AtomicBool::new(false),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn active_session(&self) -> Option<String> {
        lock_tabs(&self.tabs)
            .active_tab()
            .map(|tab| tab.session_id.clone())
    }

    async fn short_call(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        tokio::time::timeout(SHORT_CALL, self.cdp.call(Some(session), method, params))
            .await
            .map_err(|_| browser_error(format!("{method} timed out")))?
    }

    fn dialog_id(&self, session: &str) -> Option<String> {
        self.lock()
            .dialogs
            .iter()
            .find(|dialog| dialog.session_id == session)
            .map(|dialog| dialog.info.id.clone())
    }

    fn has_dialog(&self, session: &str) -> bool {
        self.dialog_id(session).is_some()
    }

    /// A page command that does not hang behind a JavaScript dialog. Input that
    /// opened the dialog counts as delivered; anything else fails.
    pub async fn page_call(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        match self.dispatch(session, method, params).await? {
            Some(reply) => Ok(reply),
            None if method.starts_with("Input.") => Ok(Value::Null),
            None => Err(dialog_open(&self.dialog_id(session).unwrap_or_default())),
        }
    }

    /// A command that acts on the page: once sent, a dialog it opens means it
    /// was delivered (the reply is then null).
    pub async fn page_action(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        Ok(self
            .dispatch(session, method, params)
            .await?
            .unwrap_or(Value::Null))
    }

    /// Fails when a dialog is already open; `None` when one opened after the
    /// command was sent and its reply is still blocked.
    async fn dispatch(&self, session: &str, method: &str, params: Value) -> Result<Option<Value>> {
        let mut changes = self.dialog_changes.subscribe();
        if let Some(id) = self.dialog_id(session) {
            return Err(dialog_open(&id));
        }
        // A task of its own: giving up must not cut a half-written command.
        let mut call = {
            let cdp = self.cdp.clone();
            let session = session.to_owned();
            let method = method.to_owned();
            tokio::spawn(async move { cdp.call(Some(&session), &method, params).await })
        };
        loop {
            tokio::select! {
                biased;
                done = &mut call => {
                    return done
                        .map_err(|_| browser_error("the page command was interrupted"))?
                        .map(Some);
                }
                changed = changes.changed() => {
                    if changed.is_ok() && self.has_dialog(session) {
                        return Ok(None);
                    }
                }
            }
        }
    }

    pub fn dialog_on(&self, session: &str) -> bool {
        self.has_dialog(session)
    }

    /// The current state; also advances `tabs_rev` when the tab list changed.
    pub fn state(&self) -> LiveState {
        let (tabs, active) = {
            let set = lock_tabs(&self.tabs);
            let tabs: Vec<(String, String, String)> = set
                .tabs
                .iter()
                .filter(|tab| tab.ready)
                .map(|tab| {
                    (
                        tab.label.clone(),
                        tab.target_id.clone(),
                        tab.session_id.clone(),
                    )
                })
                .collect();
            (tabs, set.active.clone())
        };
        let mut inner = self.lock();
        let list: Vec<(String, String, String, bool)> = tabs
            .iter()
            .map(|(label, target, _)| {
                let page = inner.pages.get(target).cloned().unwrap_or_default();
                (label.clone(), page.url, page.title, *label == active)
            })
            .collect();
        if list != inner.tab_list {
            inner.tab_list = list;
            inner.tabs_rev += 1;
        }
        let current = tabs.iter().find(|(label, _, _)| *label == active);
        let page = current
            .and_then(|(_, target, _)| inner.pages.get(target).cloned())
            .unwrap_or_default();
        let dialog = inner
            .dialogs
            .iter()
            .find(|dialog| current.is_some_and(|(_, _, sid)| *sid == dialog.session_id))
            .or_else(|| inner.dialogs.first())
            .map(|dialog| dialog.info.clone());
        LiveState {
            loading: page.loading,
            url: page.url,
            title: page.title,
            tab: active,
            tabs_rev: inner.tabs_rev,
            controller: inner.controller,
            cursor: inner.cursor.clone(),
            viewport: inner.viewport,
            dialog,
            file_chooser: inner.chooser.as_ref().map(|chooser| chooser.info.clone()),
            download: inner.download.as_ref().map(|(offer, _)| offer.clone()),
        }
    }

    /// Send the state to subscribers when it differs from the last one sent.
    pub fn publish(&self) {
        let state = self.state();
        let mut inner = self.lock();
        if inner.published.as_ref() != Some(&state) {
            inner.published = Some(state.clone());
            let _ = self.states.send(state);
        }
    }

    pub fn set_page(&self, target_id: &str, url: &str, title: &str) {
        let mut inner = self.lock();
        let page = inner.pages.entry(target_id.to_owned()).or_default();
        page.url = url.to_owned();
        page.title = title.to_owned();
    }

    /// The active tab or the tab list changed: publish and move the screencast.
    pub fn tabs_changed(self: &Arc<Self>) {
        self.lock().buttons = 0;
        self.publish();
        let live = self.clone();
        tokio::spawn(async move {
            if let Err(error) = live.sync_cast(false).await {
                tracing::warn!(%error, "browser: the screencast did not follow the tab");
            }
        });
    }

    /// Run the screencast on the active tab exactly while someone subscribes.
    /// `restart` applies new settings to a running one.
    pub async fn sync_cast(self: &Arc<Self>, restart: bool) -> Result<()> {
        if self.move_cast(restart).await? && !self.watching.swap(true, Ordering::SeqCst) {
            let live = self.clone();
            tokio::spawn(async move { live.watch_subscribers().await });
        }
        Ok(())
    }

    /// The work of [`Live::sync_cast`]; true when a stream was started.
    async fn move_cast(&self, restart: bool) -> Result<bool> {
        let _gate = self.cast_gate.lock().await;
        let wanted = if self.frames.receiver_count() > 0 {
            self.active_session()
        } else {
            None
        };
        let current = self.lock().cast.session.clone();
        if current == wanted && !restart {
            return Ok(false);
        }
        if let Some(old) = current {
            {
                let mut inner = self.lock();
                inner.cast.session = None;
                inner.cast.last = None;
            }
            let _ = self
                .short_call(&old, "Page.stopScreencast", json!({}))
                .await;
        }
        let Some(session) = wanted else {
            return Ok(false);
        };
        let params = {
            let mut inner = self.lock();
            // Set first: a frame may arrive before the reply.
            inner.cast.session = Some(session.clone());
            json!({
                "format": "jpeg",
                "quality": inner.cast.current,
                "maxWidth": inner.cast.max_width,
                "maxHeight": 1600,
                "everyNthFrame": inner.cast.every_nth,
            })
        };
        if let Err(error) = self
            .short_call(&session, "Page.startScreencast", params)
            .await
        {
            self.lock().cast.session = None;
            return Err(error);
        }
        Ok(true)
    }

    /// Dropped receivers are not announced: poll, and stop on the last one.
    async fn watch_subscribers(self: Arc<Self>) {
        loop {
            tokio::time::sleep(SUBSCRIBER_POLL).await;
            {
                let _gate = self.cast_gate.lock().await;
                if self.lock().cast.session.is_none() || self.cdp.is_closed() {
                    self.watching.store(false, Ordering::SeqCst);
                    return;
                }
            }
            if self.frames.receiver_count() == 0 {
                let _ = self.move_cast(false).await;
            }
        }
    }

    /// A new subscriber. One joining a running stream gets the last picture,
    /// because a still page sends no new one.
    pub async fn subscribe_frames(self: &Arc<Self>) -> Result<broadcast::Receiver<Vec<u8>>> {
        let receiver = self.frames.subscribe();
        self.sync_cast(false).await?;
        let last = self.lock().cast.last.clone();
        if self.frames.receiver_count() > 1
            && let Some(last) = last
        {
            let _ = self.frames.send(last);
        }
        Ok(receiver)
    }

    pub async fn configure_frames(
        self: &Arc<Self>,
        quality: u32,
        max_width: u32,
        every_nth: u32,
    ) -> Result<()> {
        let changed = {
            let mut inner = self.lock();
            let cast = &mut inner.cast;
            let next = (
                quality.clamp(MIN_QUALITY, 90),
                max_width.clamp(320, 1920),
                every_nth.clamp(1, 10),
            );
            let changed = next != (cast.quality, cast.max_width, cast.every_nth);
            if changed {
                (cast.quality, cast.max_width, cast.every_nth) = next;
                cast.current = next.0;
            }
            changed && cast.session.is_some()
        };
        if changed {
            self.sync_cast(true).await?;
        }
        Ok(())
    }

    fn on_frame(self: &Arc<Self>, session: String, params: Value) {
        if self.lock().cast.session.as_deref() != Some(session.as_str())
            || self.active_session().as_deref() != Some(session.as_str())
        {
            return;
        }
        if self.frames.receiver_count() == 0 {
            let live = self.clone();
            tokio::spawn(async move {
                let _ = live.sync_cast(false).await;
            });
            return;
        }
        let tab = lock_tabs(&self.tabs).active.clone();
        let data = params["data"].as_str().unwrap_or_default();
        let size = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map(|bytes| bytes.len());
        match size {
            Ok(size) if size <= MAX_SCREENSHOT_BYTES => {
                let mut inner = self.lock();
                inner.cast.seq += 1;
                let payload = FramePayload {
                    seq: inner.cast.seq,
                    tab,
                    w: inner.viewport.width,
                    h: inner.viewport.height,
                    dpr: inner.viewport.dpr,
                    jpeg: data.to_owned(),
                };
                if let Ok(bytes) = serde_json::to_vec(&payload) {
                    inner.cast.last = Some(bytes.clone());
                    let _ = self.frames.send(bytes);
                }
            }
            Ok(_) => {
                let lowered = {
                    let mut inner = self.lock();
                    let before = inner.cast.current;
                    inner.cast.current = before.saturating_sub(10).max(MIN_QUALITY);
                    inner.cast.current < before
                };
                if lowered {
                    let live = self.clone();
                    tokio::spawn(async move {
                        let _ = live.sync_cast(true).await;
                    });
                    return;
                }
            }
            Err(_) => {}
        }
        let live = self.clone();
        let frame = params["sessionId"].clone();
        tokio::spawn(async move {
            let _ = live
                .short_call(
                    &session,
                    "Page.screencastFrameAck",
                    json!({"sessionId": frame}),
                )
                .await;
        });
    }

    /// Resize every tab. A tab behind a dialog is resized once it closes.
    pub async fn set_viewport(self: &Arc<Self>, wanted: Viewport) -> Result<Viewport> {
        let (before, applied) = {
            let mut inner = self.lock();
            let before = inner.viewport;
            inner.viewport = clamp_viewport(wanted, inner.controller);
            // 0.74.39: the screencast width follows the pane, so frames keep
            // matching the visible page after a resize mid-stream.
            inner.cast.max_width = inner.viewport.width;
            (before, inner.viewport)
        };
        if before != applied
            && let Err(error) = self.apply_viewport().await
        {
            self.lock().viewport = before;
            return Err(error);
        }
        Ok(applied)
    }

    async fn apply_viewport(self: &Arc<Self>) -> Result<()> {
        let viewport = self.lock().viewport;
        let active = self.active_session();
        let sessions: Vec<String> = lock_tabs(&self.tabs)
            .tabs
            .iter()
            .filter(|tab| tab.ready)
            .map(|tab| tab.session_id.clone())
            .collect();
        for session in sessions {
            if self.has_dialog(&session) {
                continue;
            }
            let result = self
                .short_call(
                    &session,
                    "Emulation.setDeviceMetricsOverride",
                    metrics(viewport),
                )
                .await;
            if active.as_deref() == Some(session.as_str()) {
                result?;
            }
        }
        self.publish();
        if self.lock().cast.session.is_some() {
            self.sync_cast(true).await?;
        }
        Ok(())
    }

    pub fn note_controller(self: &Arc<Self>, controller: Controller) {
        let resize = {
            let mut inner = self.lock();
            inner.controller = controller;
            inner.buttons = 0;
            let clamped = clamp_viewport(inner.viewport, controller);
            let resize = clamped != inner.viewport;
            inner.viewport = clamped;
            // 0.74.39: the screencast width follows the (re-clamped) viewport.
            inner.cast.max_width = inner.viewport.width;
            resize
        };
        self.publish();
        if resize {
            let live = self.clone();
            tokio::spawn(async move {
                if let Err(error) = live.apply_viewport().await {
                    tracing::warn!(%error, "browser: cannot widen the page for the bot");
                }
            });
        }
    }

    fn open_dialog(self: &Arc<Self>, session: String, params: &Value) {
        let kind = params["type"].as_str().unwrap_or("alert").to_owned();
        if kind == "beforeunload" {
            // Leaving was already decided by whoever navigated.
            let live = self.clone();
            tokio::spawn(async move {
                let _ = live
                    .short_call(
                        &session,
                        "Page.handleJavaScriptDialog",
                        json!({"accept": true}),
                    )
                    .await;
            });
            return;
        }
        let info = DialogInfo {
            id: uuid::Uuid::new_v4().simple().to_string(),
            host: params["url"]
                .as_str()
                .and_then(|url| url::Url::parse(url).ok())
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_default(),
            message: truncate_chars(params["message"].as_str().unwrap_or_default(), 2000),
            default_prompt: (kind == "prompt").then(|| {
                truncate_chars(params["defaultPrompt"].as_str().unwrap_or_default(), 2000)
            }),
            kind,
        };
        let id = info.id.clone();
        {
            let mut inner = self.lock();
            inner.dialogs.retain(|held| held.session_id != session);
            inner.dialogs.push(HeldDialog {
                info,
                session_id: session,
                opened: Instant::now(),
                held: false,
            });
        }
        self.dialog_changes.send_modify(|n| *n += 1);
        self.publish();
        let live = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(EXPIRY_POLL).await;
                let expired = {
                    let inner = live.lock();
                    let Some(held) = inner.dialogs.iter().find(|held| held.info.id == id) else {
                        return;
                    };
                    let limit = match inner.controller {
                        _ if held.held => APPROVAL_DIALOG_LIMIT,
                        Controller::User => USER_DIALOG_LIMIT,
                        Controller::Bot => BOT_DIALOG_LIMIT,
                    };
                    held.opened.elapsed() >= limit
                };
                if expired || live.cdp.is_closed() {
                    let _ = live.answer_dialog(&id, false, None).await;
                    return;
                }
            }
        });
    }

    /// Keep dialog `id` open while its approval is pending (bounded).
    pub fn hold_dialog(&self, id: &str) {
        if let Some(held) = self.lock().dialogs.iter_mut().find(|d| d.info.id == id) {
            held.held = true;
        }
    }

    pub fn holding_dialog(&self) -> bool {
        self.lock().dialogs.iter().any(|dialog| dialog.held)
    }

    /// Pretend the open dialogs have waited this much longer.
    #[cfg(test)]
    pub fn age_dialogs(&self, by: Duration) {
        for held in &mut self.lock().dialogs {
            held.opened -= by;
        }
    }

    /// Drop the dialogs of one session. True when there was one.
    fn close_dialogs(&self, session: &str) -> bool {
        let closed = {
            let mut inner = self.lock();
            let before = inner.dialogs.len();
            inner.dialogs.retain(|held| held.session_id != session);
            inner.dialogs.len() != before
        };
        if closed {
            self.dialog_changes.send_modify(|n| *n += 1);
        }
        closed
    }

    pub async fn answer_dialog(
        self: &Arc<Self>,
        id: &str,
        accept: bool,
        text: Option<&str>,
    ) -> Result<()> {
        // Taken out first, so it is answered once.
        let session = {
            let mut inner = self.lock();
            let index = inner
                .dialogs
                .iter()
                .position(|held| held.info.id == id)
                .ok_or_else(|| SeraError::NotFound("no such dialog".into()))?;
            inner.dialogs.remove(index).session_id
        };
        let mut params = json!({"accept": accept});
        if let Some(text) = text {
            params["promptText"] = json!(text);
        }
        let result = self
            .short_call(&session, "Page.handleJavaScriptDialog", params)
            .await;
        self.dialog_changes.send_modify(|n| *n += 1);
        self.publish();
        // The page may have been resized while it was blocked.
        let viewport = self.lock().viewport;
        let _ = self
            .short_call(
                &session,
                "Emulation.setDeviceMetricsOverride",
                metrics(viewport),
            )
            .await;
        result.map(|_| ())
    }

    fn take_chooser(&self) -> Result<Chooser> {
        self.lock()
            .chooser
            .take()
            .ok_or_else(|| SeraError::NotFound("no file chooser is open".into()))
    }

    pub async fn chooser_set_file(&self, path: &Path) -> Result<()> {
        let chooser = self.take_chooser()?;
        let result = self
            .page_action(
                &chooser.session_id,
                "DOM.setFileInputFiles",
                json!({"files": [path.to_string_lossy()], "backendNodeId": chooser.backend_node_id}),
            )
            .await;
        self.publish();
        result.map(|_| ())
    }

    /// Interception means no native chooser is open: forgetting it is enough.
    pub fn chooser_cancel(&self) -> Result<()> {
        self.take_chooser()?;
        self.publish();
        Ok(())
    }

    pub fn download_url(&self, id: &str) -> Result<String> {
        self.lock()
            .download
            .as_ref()
            .filter(|(offer, _)| offer.id == id)
            .map(|(_, url)| url.clone())
            .ok_or_else(|| SeraError::NotFound("no such download".into()))
    }

    fn offer_download(&self, params: &Value) {
        let url = params["url"].as_str().unwrap_or_default();
        // Only a public web address can be fetched later.
        if self.bot_download.load(Ordering::SeqCst) || validate_navigation_url(url).is_err() {
            return;
        }
        let Some(host) = url::Url::parse(url)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_owned))
        else {
            return;
        };
        let filename =
            clean_download_name(params["suggestedFilename"].as_str().unwrap_or_default());
        let offer = DownloadOffer {
            id: uuid::Uuid::new_v4().simple().to_string(),
            mime: mime_for_filename(&filename).to_owned(),
            filename,
            host,
        };
        self.lock().download = Some((offer, url.to_owned()));
        self.publish();
    }

    /// Ask the page for the cursor at a point and remember it.
    pub async fn cursor_at(&self, session: &str, x: f64, y: f64) -> Result<String> {
        if !x.is_finite() || !y.is_finite() {
            return Err(SeraError::Validation("invalid pointer position".into()));
        }
        let reply = self
            .page_call(
                session,
                "Runtime.evaluate",
                json!({"expression": cursor_js(x, y), "returnByValue": true}),
            )
            .await?;
        let cursor = allowed_cursor(reply["result"]["value"].as_str().unwrap_or_default());
        self.lock().cursor = cursor.to_owned();
        self.publish();
        Ok(cursor.to_owned())
    }

    /// A throttled, non-blocking cursor probe while someone watches the state.
    pub fn probe_cursor(self: &Arc<Self>, session: String, x: f64, y: f64) {
        if self.states.receiver_count() == 0 {
            return;
        }
        {
            let mut inner = self.lock();
            if inner
                .cursor_probed
                .is_some_and(|at| at.elapsed() < CURSOR_EVERY)
            {
                return;
            }
            inner.cursor_probed = Some(Instant::now());
        }
        let live = self.clone();
        tokio::spawn(async move {
            let _ = live.cursor_at(&session, x, y).await;
        });
    }

    /// Live-view events. Runs on the event loop, so it must not wait.
    pub fn handle_event(self: &Arc<Self>, event: &CdpEvent) {
        let params = &event.params;
        match event.method.as_str() {
            "Browser.downloadWillBegin" => return self.offer_download(params),
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                let id = info["targetId"].as_str().unwrap_or_default();
                if lock_tabs(&self.tabs).owns_target(id) {
                    self.set_page(
                        id,
                        info["url"].as_str().unwrap_or_default(),
                        info["title"].as_str().unwrap_or_default(),
                    );
                    self.publish();
                }
                return;
            }
            _ => {}
        }
        // Everything else belongs to one of our page sessions.
        let Some(session) = event.session_id.as_deref() else {
            return;
        };
        let Some(target) = lock_tabs(&self.tabs)
            .tabs
            .iter()
            .find(|tab| tab.session_id == session)
            .map(|tab| tab.target_id.clone())
        else {
            return;
        };
        // A page target's main frame has the target's id.
        let main = params["frameId"].as_str() == Some(target.as_str());
        match event.method.as_str() {
            "Page.screencastFrame" => self.on_frame(session.to_owned(), params.clone()),
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" if main => {
                self.lock().pages.entry(target).or_default().loading =
                    event.method == "Page.frameStartedLoading";
                self.publish();
            }
            "Page.navigatedWithinDocument" if main => {
                self.lock().pages.entry(target).or_default().url =
                    params["url"].as_str().unwrap_or_default().to_owned();
                self.publish();
            }
            "Page.frameNavigated" if params["frame"]["parentId"].is_null() => {
                {
                    let mut inner = self.lock();
                    inner.pages.entry(target).or_default().url =
                        params["frame"]["url"].as_str().unwrap_or_default().into();
                    if inner
                        .chooser
                        .as_ref()
                        .is_some_and(|c| c.session_id == session)
                    {
                        inner.chooser = None;
                    }
                }
                self.publish();
            }
            "Page.javascriptDialogOpening" => self.open_dialog(session.to_owned(), params),
            "Page.javascriptDialogClosed" => {
                if self.close_dialogs(session) {
                    self.publish();
                }
            }
            "Page.fileChooserOpened" => {
                if let Some(node) = params["backendNodeId"].as_i64() {
                    self.lock().chooser = Some(Chooser {
                        info: ChooserInfo {
                            mode: params["mode"].as_str().unwrap_or("selectSingle").into(),
                        },
                        session_id: session.to_owned(),
                        backend_node_id: node,
                    });
                    self.publish();
                }
            }
            _ => {}
        }
    }

    /// Forget what belonged to a tab that is gone.
    pub fn forget_page(&self, target_id: &str, session: Option<&str>) {
        self.lock().pages.remove(target_id);
        if let Some(session) = session {
            self.close_dialogs(session);
            let mut inner = self.lock();
            if inner
                .chooser
                .as_ref()
                .is_some_and(|c| c.session_id == session)
            {
                inner.chooser = None;
            }
        }
    }
}
