//! The interactive live view (0.74.38): input and input batches, the page
//! size, the frame and state stream, dialogs, the file chooser, downloads and
//! copy. Like the rest of the browser API, every route acts on the
//! authenticated user's own profile (another user's id is a 404), and the ones
//! that act on the page need that user in control (409 otherwise).

use axum::extract::DefaultBodyLimit;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use super::browser::{existing_profile, manager, session_reply};
use super::*;
use crate::browser::chromium::actions::{clean_download_name, resolve_mime};
use crate::browser::chromium::live::FramePayload;
use crate::browser::guard::{host_of, validate_navigation_url, validate_resolved};
use crate::browser::manager::{
    BrowserBackend, Lease, LiveState, Modifiers, MouseAction, MouseButton, PageInfo, Viewport,
};
use crate::browser::tools_ext::MAX_FILE_BYTES;
use crate::browser::tools_input::{MAX_COPY_CHARS, MAX_PROMPT_CHARS, valid_key};
use crate::browser::{BrowserManager, Controller};

const MAX_INPUT_TEXT_CHARS: usize = 2000;
const MAX_COORD: f64 = 4000.0;
const MAX_SCROLL: f64 = 5000.0;
const MAX_BATCH_EVENTS: usize = 32;
const MAX_FILENAME_CHARS: usize = 200;
const MAX_ID_CHARS: usize = 64;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn routes() -> Router<Arc<ApiState>> {
    Router::new().route(
        "/v1/browser/sessions/{id}/file-chooser",
        // Raw body, read explicitly under the file ceiling.
        post(session_file_chooser).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize + 4096)),
    )
}

fn invalid(text: &str) -> SeraError {
    SeraError::Validation(text.into())
}

/// Add what only the live page knows to a session entry.
pub(super) async fn add_live(
    browser: &BrowserManager,
    user: &str,
    profile: &str,
    info: &mut Value,
) {
    if info["active"] != true {
        return;
    }
    let Ok(live) = browser.live_state(user, profile).await else {
        return;
    };
    info["loading"] = json!(live.loading);
    info["viewport"] = json!(live.viewport);
    info["cursor"] = json!(live.cursor);
    if let Some(dialog) = live.dialog {
        info["dialog"] = json!(dialog);
    }
    if let Some(chooser) = live.file_chooser {
        info["file_chooser"] = json!(chooser);
    }
    if let Some(offer) = live.download {
        info["download"] = json!(offer);
    }
}

fn audit(state: &ApiState, user: &ActingUser, event: &str, detail: &Value) -> Result<()> {
    state.store.record_audit(
        &user.id,
        event,
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(detail),
    )?;
    Ok(())
}

// ---- input ----

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Button {
    Left,
    Right,
    Middle,
}

impl From<Button> for MouseButton {
    fn from(button: Button) -> Self {
        match button {
            Button::Left => Self::Left,
            Button::Right => Self::Right,
            Button::Middle => Self::Middle,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum PointerStep {
    Move,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Held {
    Ctrl,
    Shift,
    Alt,
    Meta,
}

fn held(list: &[Held]) -> Modifiers {
    let mut mods = Modifiers::default();
    for key in list {
        match key {
            Held::Ctrl => mods.ctrl = true,
            Held::Shift => mods.shift = true,
            Held::Alt => mods.alt = true,
            Held::Meta => mods.meta = true,
        }
    }
    mods
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum BrowserInput {
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<Button>,
        #[serde(default)]
        count: Option<u32>,
        #[serde(default)]
        modifiers: Vec<Held>,
    },
    Mouse {
        action: PointerStep,
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<Button>,
        #[serde(default)]
        modifiers: Vec<Held>,
    },
    Wheel {
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        dx: f64,
        dy: f64,
        #[serde(default)]
        modifiers: Vec<Held>,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        #[serde(default)]
        modifiers: Vec<Held>,
    },
    Scroll {
        dy: f64,
    },
    Navigate {
        url: String,
    },
    /// History of the active tab (the owner's back, forward and reload buttons).
    Back,
    Forward,
    Reload,
}

impl BrowserInput {
    /// A safe label for the audit log. Never includes text, keys or URLs:
    /// typed text can be a password.
    pub(super) fn audit_kind(&self) -> &'static str {
        match self {
            BrowserInput::Click { .. } => "click",
            BrowserInput::Mouse { .. } => "mouse",
            BrowserInput::Wheel { .. } => "wheel",
            BrowserInput::Text { .. } => "text",
            BrowserInput::Key { .. } => "key",
            BrowserInput::Scroll { .. } => "scroll",
            BrowserInput::Navigate { .. } => "navigate",
            BrowserInput::Back => "back",
            BrowserInput::Forward => "forward",
            BrowserInput::Reload => "reload",
        }
    }
}

fn coord(value: f64) -> Result<()> {
    if value.is_finite() && (0.0..=MAX_COORD).contains(&value) {
        Ok(())
    } else {
        Err(invalid("coordinates out of range"))
    }
}

fn delta(value: f64) -> Result<()> {
    if value.is_finite() && value.abs() <= MAX_SCROLL {
        Ok(())
    } else {
        Err(invalid("scroll out of range"))
    }
}

fn check_input(input: &BrowserInput) -> Result<()> {
    let modifiers = match input {
        BrowserInput::Click {
            x,
            y,
            count,
            modifiers,
            ..
        } => {
            coord(*x)?;
            coord(*y)?;
            if count.is_some_and(|count| !(1..=3).contains(&count)) {
                return Err(invalid("count must be 1 to 3"));
            }
            modifiers.len()
        }
        BrowserInput::Mouse {
            x, y, modifiers, ..
        } => {
            coord(*x)?;
            coord(*y)?;
            modifiers.len()
        }
        BrowserInput::Wheel {
            x,
            y,
            dx,
            dy,
            modifiers,
        } => {
            if x.is_some() != y.is_some() {
                return Err(invalid("give both x and y or neither"));
            }
            for value in [x, y].into_iter().flatten() {
                coord(*value)?;
            }
            delta(*dx)?;
            delta(*dy)?;
            modifiers.len()
        }
        BrowserInput::Text { text } => {
            if text.is_empty() || text.chars().count() > MAX_INPUT_TEXT_CHARS {
                return Err(invalid("text must be 1..2000 characters"));
            }
            0
        }
        BrowserInput::Key { key, modifiers } => {
            if !valid_key(key) {
                return Err(invalid("unsupported key"));
            }
            modifiers.len()
        }
        BrowserInput::Scroll { dy } => {
            delta(*dy)?;
            0
        }
        BrowserInput::Navigate { .. }
        | BrowserInput::Back
        | BrowserInput::Forward
        | BrowserInput::Reload => 0,
    };
    if modifiers > 4 {
        return Err(invalid("too many modifiers"));
    }
    Ok(())
}

/// Back, forward and reload land on a page the guard has not checked at the
/// top level. A non-public landing is reset to `about:blank`, as bot
/// navigation does.
async fn check_landing(backend: &dyn BrowserBackend, landed: PageInfo) -> Result<()> {
    if validate_navigation_url(&landed.url).is_err() && landed.url != "about:blank" {
        let _ = backend.navigate("about:blank").await;
        return Err(SeraError::Validation(
            "navigation ended on a non-public address and was reset".into(),
        ));
    }
    Ok(())
}

/// Send one pointer, wheel, key, text or scroll event; returns the page point
/// it acted on. Navigation and history are handled by the single-input route.
async fn apply_event(
    backend: &dyn BrowserBackend,
    input: &BrowserInput,
) -> Result<Option<(f64, f64)>> {
    Ok(match input {
        BrowserInput::Click {
            x,
            y,
            button,
            count,
            modifiers,
        } => {
            let button = button.map_or(MouseButton::Left, MouseButton::from);
            let count = count.unwrap_or(1);
            let mods = held(modifiers);
            if button == MouseButton::Left && count == 1 && mods == Modifiers::default() {
                backend.click_at(*x, *y).await?;
            } else {
                backend
                    .mouse(MouseAction::Click, *x, *y, button, count, mods)
                    .await?;
            }
            Some((*x, *y))
        }
        BrowserInput::Mouse {
            action,
            x,
            y,
            button,
            modifiers,
        } => {
            let (action, fallback, count) = match action {
                PointerStep::Move => (MouseAction::Move, MouseButton::None, 0),
                PointerStep::Down => (MouseAction::Down, MouseButton::Left, 1),
                PointerStep::Up => (MouseAction::Up, MouseButton::Left, 1),
            };
            let button = button.map_or(fallback, MouseButton::from);
            backend
                .mouse(action, *x, *y, button, count, held(modifiers))
                .await?;
            Some((*x, *y))
        }
        BrowserInput::Wheel {
            x,
            y,
            dx,
            dy,
            modifiers,
        } => {
            let (x, y) = match (x, y, backend.pointer()) {
                (Some(x), Some(y), _) => (*x, *y),
                (_, _, Some(pointer)) => (pointer.x, pointer.y),
                _ => {
                    let viewport = backend.viewport().await?;
                    (
                        f64::from(viewport.width) / 2.0,
                        f64::from(viewport.height) / 2.0,
                    )
                }
            };
            backend.wheel(x, y, *dx, *dy, held(modifiers)).await?;
            Some((x, y))
        }
        BrowserInput::Text { text } => {
            backend.insert_text(text).await?;
            None
        }
        BrowserInput::Key { key, modifiers } => {
            let mods = held(modifiers);
            if mods == Modifiers::default() {
                backend.press(key).await?;
            } else {
                backend.press_chord(key, mods).await?;
            }
            None
        }
        BrowserInput::Scroll { dy } => {
            backend.scroll(*dy).await?;
            None
        }
        BrowserInput::Navigate { .. }
        | BrowserInput::Back
        | BrowserInput::Forward
        | BrowserInput::Reload => return Err(invalid("navigation cannot be batched")),
    })
}

pub(super) async fn input_for(
    state: &ApiState,
    user: &ActingUser,
    profile: &str,
    input: BrowserInput,
) -> Result<Json<Value>> {
    let browser = manager(state)?;
    // Validate before touching the session.
    check_input(&input)?;
    let url = match &input {
        BrowserInput::Navigate { url } => Some(validate_resolved(url).await?),
        _ => None,
    };
    let lease = browser.user_lease(&user.id, profile).await?;
    let backend = lease.backend();
    let landed = match (&input, url) {
        (BrowserInput::Navigate { .. }, Some(url)) => Some(backend.navigate(url.as_str()).await?),
        (BrowserInput::Back, _) => Some(backend.history_step(-1).await?),
        (BrowserInput::Forward, _) => Some(backend.history_step(1).await?),
        (BrowserInput::Reload, _) => Some(backend.reload().await?),
        _ => {
            apply_event(backend.as_ref(), &input).await?;
            None
        }
    };
    if let Some(landed) = landed {
        if !matches!(input, BrowserInput::Navigate { .. }) {
            check_landing(backend.as_ref(), landed.clone()).await?;
        }
        lease.note_navigation(&landed.url);
        browser.note_signin_url(&user.id, profile, &landed.url);
    }
    drop(lease);
    // 0.74.39: every live input is audited by kind only — typed text and keys
    // are never logged (they can be secrets).
    audit(
        state,
        user,
        "browser.live_input",
        &json!({"profile": profile, "kind": input.audit_kind()}),
    )?;
    session_reply(
        state,
        user,
        profile,
        browser.info(&user.id, profile).await.to_json(),
    )
    .await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchRequest {
    events: Vec<BrowserInput>,
}

/// A failed batch: the usual error body plus how many events were applied.
async fn batch_error(error: SeraError, applied: usize) -> Response {
    let response = error.into_response();
    let status = response.status();
    let mut body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or_else(|| json!({}));
    body["applied"] = json!(applied);
    (status, Json(body)).into_response()
}

/// `POST /v1/browser/sessions/{id}/input/batch`: up to 32 events in order
/// under one lease. Every event is checked before the first one is sent.
pub(super) async fn session_input_batch(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(batch): Json<BatchRequest>,
) -> Result<Response> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    if batch.events.is_empty() || batch.events.len() > MAX_BATCH_EVENTS {
        return Ok(batch_error(invalid("a batch holds 1 to 32 events"), 0).await);
    }
    for event in &batch.events {
        let checked = match event {
            BrowserInput::Navigate { .. }
            | BrowserInput::Back
            | BrowserInput::Forward
            | BrowserInput::Reload => Err(invalid("navigation cannot be batched")),
            _ => check_input(event),
        };
        if let Err(error) = checked {
            return Ok(batch_error(error, 0).await);
        }
    }
    let lease = browser.user_lease(&user.id, &id).await?;
    let backend = lease.backend();
    let mut point = None;
    for (applied, event) in batch.events.iter().enumerate() {
        match apply_event(backend.as_ref(), event).await {
            Ok(at) => point = at.or(point),
            Err(error) => return Ok(batch_error(error, applied).await),
        }
    }
    let cursor = match point {
        Some((x, y)) => backend.cursor_at(x, y).await.ok(),
        None => None,
    };
    let seq = backend.pointer().map_or(0, |pointer| pointer.seq);
    // 0.74.39: audited by kinds only, never the events themselves.
    let kinds: Vec<&str> = batch
        .events
        .iter()
        .map(|event| event.audit_kind())
        .collect();
    audit(
        &state,
        &user,
        "browser.live_input_batch",
        &json!({"profile": id, "kinds": kinds}),
    )?;
    Ok(Json(json!({
        "applied": batch.events.len(),
        "cursor": cursor,
        "seq": seq,
    }))
    .into_response())
}

// ---- page size and frames ----

fn one() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ViewportRequest {
    width: u32,
    height: u32,
    #[serde(default = "one")]
    dpr: f64,
}

/// `POST /v1/browser/sessions/{id}/viewport`, whoever is in control. Replies
/// with the size the browser applied.
pub(super) async fn session_viewport(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(wanted): Json<ViewportRequest>,
) -> Result<Json<Viewport>> {
    existing_profile(&state, &user, &id)?;
    if !(320..=1920).contains(&wanted.width)
        || !(240..=1200).contains(&wanted.height)
        || !(1.0..=2.0).contains(&wanted.dpr)
    {
        return Err(invalid("viewport out of range"));
    }
    let applied = manager(&state)?
        .set_viewport(
            &user.id,
            &id,
            Viewport {
                width: wanted.width,
                height: wanted.height,
                dpr: wanted.dpr,
            },
        )
        .await?;
    Ok(Json(applied))
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FramesConfig {
    q: u32,
    max_w: u32,
    every: u32,
}

#[derive(Debug, Deserialize)]
pub(super) struct FramesQuery {
    q: Option<u32>,
    max_w: Option<u32>,
    every: Option<u32>,
}

fn check_frames(config: FramesConfig) -> Result<()> {
    if (20..=90).contains(&config.q)
        && (320..=2560).contains(&config.max_w)
        && (1..=6).contains(&config.every)
    {
        Ok(())
    } else {
        Err(invalid("frame settings out of range"))
    }
}

/// The session's lease for whoever is in control right now.
async fn current_lease(browser: &BrowserManager, user: &str, profile: &str) -> Result<Lease> {
    if browser.info(user, profile).await.controller == Controller::User {
        browser.user_lease(user, profile).await
    } else if browser.info(user, profile).await.active {
        browser.bot_lease(user, profile, false, None).await
    } else {
        Err(SeraError::NotFound("no browser session".into()))
    }
}

async fn configure_frames(
    browser: &BrowserManager,
    user: &str,
    profile: &str,
    config: FramesConfig,
) -> Result<()> {
    let lease = current_lease(browser, user, profile).await?;
    lease
        .backend()
        .frames_config(config.q, config.max_w, config.every)
        .await
}

/// `POST /v1/browser/sessions/{id}/frames/config`
pub(super) async fn session_frames_config(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(config): Json<FramesConfig>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    check_frames(config)?;
    configure_frames(manager(&state)?, &user.id, &id, config).await?;
    Ok(Json(json!({"applied": true})))
}

struct Feed {
    browser: Arc<BrowserManager>,
    user: String,
    profile: String,
    /// A state to send before anything else.
    pending: Option<LiveState>,
    states: Option<Receiver<LiveState>>,
    frames: Receiver<Vec<u8>>,
}

async fn next_state(
    states: &mut Option<Receiver<LiveState>>,
) -> std::result::Result<LiveState, RecvError> {
    match states {
        Some(states) => states.recv().await,
        None => std::future::pending().await,
    }
}

impl Feed {
    fn state_event(&self, live: &LiveState) -> SseEvent {
        self.browser
            .note_signin_url(&self.user, &self.profile, &live.url);
        SseEvent::default()
            .event("state")
            .data(json!(live).to_string())
    }

    async fn next(&mut self) -> Option<SseEvent> {
        loop {
            if let Some(live) = self.pending.take() {
                return Some(self.state_event(&live));
            }
            tokio::select! {
                biased;
                live = next_state(&mut self.states) => match live {
                    Ok(live) => return Some(self.state_event(&live)),
                    Err(RecvError::Lagged(_)) => {
                        self.pending = self.browser.live_state(&self.user, &self.profile).await.ok();
                    }
                    Err(RecvError::Closed) => self.states = None,
                },
                frame = self.frames.recv() => match frame {
                    Ok(bytes) => {
                        if let Ok(frame) = serde_json::from_slice::<FramePayload>(&bytes) {
                            return Some(
                                SseEvent::default()
                                    .event("frame")
                                    .id(frame.seq.to_string())
                                    .data(json!(frame).to_string()),
                            );
                        }
                    }
                    // A slow client misses frames; keep streaming.
                    Err(RecvError::Lagged(lagged)) => {
                        return Some(
                            SseEvent::default()
                                .event("skip")
                                .data(json!({"lagged": lagged}).to_string()),
                        );
                    }
                    Err(RecvError::Closed) => return None,
                },
            }
        }
    }
}

/// `GET /v1/browser/sessions/{id}/frames` — SSE: `state` on connect and on
/// every change, `frame` per screencast picture, `skip` when frames were
/// missed. Clients that cannot stream fall back to polling `/screenshot`.
pub(super) async fn session_frames(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Query(query): Query<FramesQuery>,
) -> Result<Response> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?.clone();
    if query.q.is_some() || query.max_w.is_some() || query.every.is_some() {
        let config = FramesConfig {
            q: query.q.unwrap_or(65),
            max_w: query.max_w.unwrap_or(1280),
            every: query.every.unwrap_or(1),
        };
        check_frames(config)?;
        configure_frames(&browser, &user.id, &id, config).await?;
    }
    // Subscribe before reading the state, so no change falls between them.
    let states = browser.state_stream(&user.id, &id).await.ok();
    let pending = browser.live_state(&user.id, &id).await.ok();
    let frames = browser.frames(&user.id, &id).await?;
    let feed = Feed {
        browser,
        user: user.id.clone(),
        profile: id,
        pending,
        states,
        frames,
    };
    let stream = futures::stream::unfold(feed, |mut feed| async move {
        feed.next()
            .await
            .map(|event| (Ok::<_, Infallible>(event), feed))
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        "x-accel-buffering",
        axum::http::HeaderValue::from_static("no"),
    );
    Ok(response)
}

// ---- dialogs, files, downloads, copy ----

fn valid_id(id: &str) -> bool {
    (1..=MAX_ID_CHARS).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DialogAnswer {
    id: String,
    accept: bool,
    #[serde(default)]
    prompt_text: Option<String>,
}

/// `POST /v1/browser/sessions/{id}/dialog`
pub(super) async fn session_dialog(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(answer): Json<DialogAnswer>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    if !valid_id(&answer.id)
        || answer
            .prompt_text
            .as_ref()
            .is_some_and(|text| text.chars().count() > MAX_PROMPT_CHARS)
    {
        return Err(invalid("invalid dialog answer"));
    }
    let lease = browser.user_lease(&user.id, &id).await?;
    lease
        .backend()
        .answer_dialog(&answer.id, answer.accept, answer.prompt_text.as_deref())
        .await?;
    drop(lease);
    session_reply(
        &state,
        &user,
        &id,
        browser.info(&user.id, &id).await.to_json(),
    )
    .await
}

async fn page_host(lease: &Lease) -> String {
    lease
        .backend()
        .info()
        .await
        .ok()
        .and_then(|page| host_of(&page.url))
        .unwrap_or_default()
}

/// `POST /v1/browser/sessions/{id}/file-chooser`: give the page's open file
/// chooser one file (raw body, `X-Filename`). A private copy is kept until
/// the browser session closes, because the page reads it later.
async fn session_file_chooser(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    let filename = headers
        .get("x-filename")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.chars().count() <= MAX_FILENAME_CHARS)
        .ok_or_else(|| invalid("X-Filename is required and at most 200 characters"))?
        .to_owned();
    state.runtime.scan_owner_output(&user.id, &filename)?;
    let filename = clean_download_name(&filename);
    state.runtime.scan_owner_output(&user.id, &filename)?;
    let Ok(bytes) = axum::body::to_bytes(body, MAX_FILE_BYTES as usize).await else {
        return Ok((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error": "the file exceeds the 25 MB limit", "code": "validation"})),
        )
            .into_response());
    };
    if bytes.is_empty() {
        return Err(invalid("the file is empty"));
    }
    let lease = browser.user_lease(&user.id, &id).await?;
    let host = page_host(&lease).await;
    let path = lease.stage_upload(&browser.temp_dir(&user.id)?, &filename, &bytes)?;
    if let Err(error) = lease.backend().chooser_set_file(&path).await {
        lease.discard_upload(&path);
        return Err(error);
    }
    drop(lease);
    audit(
        &state,
        &user,
        "browser.user_upload",
        &json!({"profile": id, "host": host, "filename": filename, "bytes": bytes.len()}),
    )?;
    Ok(session_reply(
        &state,
        &user,
        &id,
        browser.info(&user.id, &id).await.to_json(),
    )
    .await?
    .into_response())
}

/// `POST /v1/browser/sessions/{id}/file-chooser/cancel`
pub(super) async fn session_file_chooser_cancel(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    let lease = browser.user_lease(&user.id, &id).await?;
    lease.backend().chooser_cancel().await?;
    drop(lease);
    session_reply(
        &state,
        &user,
        &id,
        browser.info(&user.id, &id).await.to_json(),
    )
    .await
}

/// `POST /v1/browser/sessions/{id}/downloads/{offer}/save`: fetch the file
/// the page offered into the member's Library.
pub(super) async fn session_download_save(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, offer)): Path<(String, String)>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let browser = manager(&state)?;
    if !valid_id(&offer) {
        return Err(SeraError::NotFound("no such download".into()));
    }
    let lease = browser.user_lease(&user.id, &id).await?;
    let offered_name = lease
        .backend()
        .live_state()
        .await
        .ok()
        .and_then(|live| live.download)
        .filter(|current| current.id == offer)
        .map(|current| current.filename);
    // The URL never leaves the server and gets the public-address check.
    let url = validate_resolved(&lease.backend().download_offer(&offer).await?).await?;
    let host = url.host_str().unwrap_or_default().to_owned();
    let file = lease
        .backend()
        .download_url(url.as_str(), DOWNLOAD_TIMEOUT, MAX_FILE_BYTES)
        .await?;
    drop(lease);
    if file.bytes.is_empty() || file.bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("the file is empty or larger than 25 MB"));
    }
    let filename = clean_download_name(offered_name.as_deref().unwrap_or(&file.filename));
    state.runtime.scan_owner_output(&user.id, &filename)?;
    let stored = state.artifacts.save(
        &file.bytes,
        &filename,
        crate::maker::ArtifactMeta {
            title: filename.clone(),
            filename: filename.clone(),
            language: crate::domain::Language::En,
            source_artifact: None,
            created_at: Utc::now(),
        },
    )?;
    state
        .runtime
        .scan_owner_output(&user.id, &stored.filename)?;
    state.store.record_conversation_artifact(
        &user.id,
        crate::library::LIBRARY_SCOPE,
        None,
        crate::library::LIBRARY_UPLOAD_TOOL,
        &stored.hash,
        &stored.filename,
        Some(&stored.meta.title),
    )?;
    let mime = resolve_mime(Some(&file.mime), &stored.filename, &stored.bytes);
    let onedrive =
        crate::library::LibraryMirror::new((*state.config).clone(), state.onedrive.clone())
            .mirror(&user.id, &stored.filename, &stored.bytes, &mime)
            .await;
    audit(
        &state,
        &user,
        "browser.user_download",
        &json!({
            "profile": id,
            "host": host,
            "artifact_hash": stored.hash,
            "filename": stored.filename,
            "bytes": stored.bytes.len(),
            "onedrive": onedrive,
        }),
    )?;
    Ok(Json(json!({
        "artifact_hash": stored.hash,
        "filename": stored.filename,
        "mime": mime,
        "bytes": stored.bytes.len(),
    })))
}

/// `POST /v1/browser/sessions/{id}/copy`: the page's selected text, with
/// typed vault secrets scrubbed. Password fields are refused by the backend.
pub(super) async fn session_copy(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    existing_profile(&state, &user, &id)?;
    let lease = manager(&state)?.user_lease(&user.id, &id).await?;
    let text = lease.backend().selection_text(MAX_COPY_CHARS).await?;
    let text = truncate_chars(&lease.redact(&text), MAX_COPY_CHARS);
    drop(lease);
    state.runtime.scan_owner_output(&user.id, &text)?;
    audit(
        &state,
        &user,
        "browser.copy",
        &json!({"profile": id, "chars": text.chars().count()}),
    )?;
    Ok(Json(json!({"text": text})))
}
