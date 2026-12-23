//! Live browser frames (0.74.38): one server-sent event stream for the
//! browser being watched (`GET /v1/browser/sessions/{id}/frames`).
//!
//! Frames never touch the console's state: the newest JPEG per session sits in
//! a [`FrameStore`] that the picture reads directly. Only the occasional page
//! state and the stream coming up or going down are reported to the panel,
//! which polls screenshots whenever no stream is live (an older server answers
//! `404`). A failed stream is tried again after [`RETRY_EVERY`].

use crate::events::SseParser;
use crate::worker::Credentials;
use crate::{
    ApiClient, BrowserDialog, BrowserDownloadOffer, BrowserFileChooser, BrowserViewport,
    FramesConfig,
};
use base64::Engine as _;
use reqwest::{blocking::Client, redirect::Policy};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::{ErrorKind, Read},
    net::SocketAddr,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;
use url::Url;

/// A frame is a base64 JPEG in one event line.
const MAX_FRAME_EVENT: usize = 1024 * 1024;
const MAX_FRAME_BYTES: usize = 768 * 1024;
const READ_CHUNK: usize = 64 * 1024;
const STOP_POLL: Duration = Duration::from_millis(200);
/// The server sends keep-alives; this long without a byte means a dead socket.
const IDLE_TIMEOUT: Duration = Duration::from_secs(40);
/// How long screenshot polling stands in before the stream is tried again.
pub const RETRY_EVERY: Duration = Duration::from_secs(30);
/// Quality comes back one step after this long without pressure.
const RECOVER_AFTER: Duration = Duration::from_secs(5);
/// At most one step down per this long, so one hiccup costs one step.
const STEP_EVERY: Duration = Duration::from_secs(1);
const MEASURE: Duration = Duration::from_secs(2);
/// More than this many frame bytes per second is too much for the link.
const HIGH_BYTES_PER_SEC: usize = 1_500_000;
const MAX_LEVEL: u8 = 3;

/// Picture quality that follows the link: cheaper while the bot drives, one
/// step down when the server skips frames or the stream gets heavy.
#[derive(Debug)]
pub struct Adaptive {
    level: u8,
    pressed: Instant,
    stepped: Option<Instant>,
    window: Instant,
    bytes: usize,
}

impl Adaptive {
    pub fn new(now: Instant) -> Self {
        Self {
            level: 0,
            pressed: now,
            stepped: None,
            window: now,
            bytes: 0,
        }
    }

    pub fn config(&self, human: bool) -> FramesConfig {
        let level = u32::from(self.level);
        let (q, every) = if human { (65_u32, 1) } else { (45, 2) };
        FramesConfig {
            // The server accepts a quality of 20 or more.
            q: q.saturating_sub(level * 10).max(20),
            max_w: [1920, 1440, 1152, 960][usize::from(self.level)],
            every: every + level.div_ceil(2),
        }
    }

    fn step_down(&mut self, now: Instant) {
        self.pressed = now;
        if self
            .stepped
            .is_none_or(|at| now.saturating_duration_since(at) >= STEP_EVERY)
        {
            self.level = (self.level + 1).min(MAX_LEVEL);
            self.stepped = Some(now);
        }
    }

    /// The server dropped frames this reader was too slow for.
    pub fn skipped(&mut self, now: Instant) {
        self.step_down(now);
    }

    pub fn frame(&mut self, bytes: usize, now: Instant) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.tick(now);
    }

    /// Close the measuring window and recover a step after a calm stretch.
    pub fn tick(&mut self, now: Instant) {
        let span = now.saturating_duration_since(self.window);
        if span >= MEASURE {
            let rate = self.bytes as f64 / span.as_secs_f64();
            self.window = now;
            self.bytes = 0;
            if rate > HIGH_BYTES_PER_SEC as f64 {
                self.step_down(now);
                return;
            }
        }
        if self.level > 0 && now.saturating_duration_since(self.pressed) >= RECOVER_AFTER {
            self.level -= 1;
            self.pressed = now;
        }
    }
}

/// The newest picture of one browser.
#[derive(Clone, Debug)]
pub struct LiveFrame {
    /// Local counter: grows with every stored frame, so a picture address is
    /// never reused.
    pub seq: u64,
    pub tab: String,
    pub width: u32,
    pub height: u32,
    pub jpeg: Arc<Vec<u8>>,
}

#[derive(Default)]
struct Pictures {
    next: u64,
    frames: HashMap<String, LiveFrame>,
}

/// The newest frame per session, shared with the picture on screen.
#[derive(Clone)]
pub struct FrameStore {
    pictures: Arc<Mutex<Pictures>>,
    changed: Arc<watch::Sender<u64>>,
}

impl Default for FrameStore {
    fn default() -> Self {
        Self {
            pictures: Arc::default(),
            changed: Arc::new(watch::channel(0).0),
        }
    }
}

impl FrameStore {
    fn lock(&self) -> MutexGuard<'_, Pictures> {
        self.pictures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn put(&self, id: &str, tab: String, width: u32, height: u32, jpeg: Vec<u8>) {
        let seq = {
            let mut pictures = self.lock();
            pictures.next += 1;
            let seq = pictures.next;
            pictures.frames.insert(
                id.to_owned(),
                LiveFrame {
                    seq,
                    tab,
                    width,
                    height,
                    jpeg: Arc::new(jpeg),
                },
            );
            seq
        };
        self.changed.send_replace(seq);
    }

    pub fn get(&self, id: &str) -> Option<LiveFrame> {
        self.lock().frames.get(id).cloned()
    }

    pub fn has(&self, id: &str) -> bool {
        self.lock().frames.contains_key(id)
    }

    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.lock().frames.retain(|id, _| keep(id));
    }

    pub fn clear(&self) {
        self.lock().frames.clear();
    }

    /// Wakes with every stored frame.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

/// The `state` event: everything the live view shows besides the picture.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct LiveState {
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub tabs_rev: u64,
    #[serde(default)]
    pub controller: Option<crate::BrowserController>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub viewport: Option<BrowserViewport>,
    #[serde(default)]
    pub dialog: Option<BrowserDialog>,
    #[serde(default)]
    pub file_chooser: Option<BrowserFileChooser>,
    #[serde(default)]
    pub download: Option<BrowserDownloadOffer>,
}

impl LiveState {
    /// Parse one event and cut or drop anything out of bounds.
    pub fn parse(data: &str) -> Option<Self> {
        let mut state: Self = serde_json::from_str(data).ok()?;
        let clip = |value: &mut Option<String>, max: usize| {
            if let Some(text) = value {
                *text = text.chars().filter(|c| !c.is_control()).take(max).collect();
            }
        };
        clip(&mut state.url, 2048);
        clip(&mut state.title, 512);
        clip(&mut state.cursor, 64);
        state.dialog = state.dialog.filter(crate::valid_dialog);
        state.download = state.download.filter(crate::valid_download_offer);
        Some(state)
    }
}

#[derive(Deserialize)]
struct FrameEvent {
    #[serde(default)]
    tab: String,
    w: f64,
    h: f64,
    jpeg: String,
}

/// A decoded frame: tab, CSS width and height, and the JPEG.
fn decode_frame(data: &str) -> Option<(String, u32, u32, Vec<u8>)> {
    let event: FrameEvent = serde_json::from_str(data).ok()?;
    let size = |v: f64| (v.is_finite() && (1.0..=8192.0).contains(&v)).then(|| v.round() as u32);
    let (w, h) = (size(event.w)?, size(event.h)?);
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(event.jpeg.as_bytes())
        .ok()?;
    let ok = jpeg.len() >= 4 && jpeg.len() <= MAX_FRAME_BYTES && jpeg[..3] == [0xFF, 0xD8, 0xFF];
    ok.then(|| (event.tab.chars().take(16).collect(), w, h, jpeg))
}

/// What the panel hears from the stream.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamUpdate {
    /// Frames are arriving: screenshot polling can stop.
    Live(String),
    State(String, Box<LiveState>),
    /// No stream any more: poll screenshots.
    Down(String),
}

struct Active {
    id: String,
    generation: u64,
    stop: Arc<AtomicBool>,
    human: Arc<AtomicBool>,
}

/// The one running stream, and when failed ones may be tried again.
pub struct FrameStreams {
    store: FrameStore,
    wake: Arc<AtomicBool>,
    sender: Sender<(u64, StreamUpdate)>,
    updates: Receiver<(u64, StreamUpdate)>,
    active: Option<Active>,
    generation: u64,
    retry: HashMap<String, Instant>,
}

impl FrameStreams {
    pub fn new(store: FrameStore, wake: Arc<AtomicBool>) -> Self {
        let (sender, updates) = mpsc::channel();
        Self {
            store,
            wake,
            sender,
            updates,
            active: None,
            generation: 0,
            retry: HashMap::new(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.active.is_some()
    }

    /// Watch `wanted` (or nothing). Returns the session whose stream was just
    /// stopped, so the caller can go back to polling it.
    pub fn sync(
        &mut self,
        wanted: Option<&str>,
        human: bool,
        credentials: &Credentials,
        now: Instant,
    ) -> Option<String> {
        if let Some(active) = &self.active
            && wanted == Some(active.id.as_str())
        {
            active.human.store(human, Ordering::SeqCst);
            return None;
        }
        let stopped = self.stop();
        let Some(id) = wanted else {
            return stopped;
        };
        if self.retry.get(id).is_some_and(|at| now < *at) {
            return stopped;
        }
        self.retry.remove(id);
        self.generation += 1;
        let active = Active {
            id: id.to_owned(),
            generation: self.generation,
            stop: Arc::new(AtomicBool::new(false)),
            human: Arc::new(AtomicBool::new(human)),
        };
        let job = Job {
            id: active.id.clone(),
            generation: active.generation,
            endpoint: credentials.endpoint.clone(),
            token: credentials.token.clone(),
            stop: Arc::clone(&active.stop),
            human: Arc::clone(&active.human),
            store: self.store.clone(),
            sender: self.sender.clone(),
            wake: Arc::clone(&self.wake),
        };
        if std::thread::Builder::new()
            .name("serabot-frames".into())
            .spawn(move || job.run())
            .is_ok()
        {
            self.active = Some(active);
        } else {
            self.retry.insert(id.to_owned(), now + RETRY_EVERY);
        }
        stopped
    }

    fn stop(&mut self) -> Option<String> {
        let active = self.active.take()?;
        active.stop.store(true, Ordering::SeqCst);
        Some(active.id)
    }

    /// The next update of the running stream; stale ones are dropped.
    pub fn try_recv(&mut self, now: Instant) -> Option<StreamUpdate> {
        while let Ok((generation, update)) = self.updates.try_recv() {
            let current = self
                .active
                .as_ref()
                .is_some_and(|active| active.generation == generation);
            if !current {
                continue;
            }
            if let StreamUpdate::Down(id) = &update {
                self.retry.insert(id.clone(), now + RETRY_EVERY);
                self.active = None;
            }
            return Some(update);
        }
        None
    }
}

impl Drop for FrameStreams {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Job {
    id: String,
    generation: u64,
    endpoint: Url,
    token: SecretString,
    stop: Arc<AtomicBool>,
    human: Arc<AtomicBool>,
    store: FrameStore,
    sender: Sender<(u64, StreamUpdate)>,
    wake: Arc<AtomicBool>,
}

impl Job {
    fn emit(&self, update: StreamUpdate) {
        if self.sender.send((self.generation, update)).is_ok() {
            self.wake.store(true, Ordering::Release);
        }
    }

    fn run(self) {
        self.stream();
        if !self.stop.load(Ordering::SeqCst) {
            self.emit(StreamUpdate::Down(self.id.clone()));
        }
    }

    fn open(&self, config: FramesConfig) -> Option<reqwest::blocking::Response> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut().ok()?.clear().extend([
            "v1",
            "browser",
            "sessions",
            self.id.as_str(),
            "frames",
        ]);
        url.query_pairs_mut()
            .append_pair("q", &config.q.to_string())
            .append_pair("max_w", &config.max_w.to_string())
            .append_pair("every", &config.every.to_string());
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .connect_timeout(crate::net_policy::CONNECT_TIMEOUT)
            .tcp_keepalive(Duration::from_secs(30))
            // reqwest defaults to a 30 s total timeout; a stream is long-lived.
            .timeout(None::<Duration>);
        if self.endpoint.host_str() == Some("localhost") {
            // Never send a plaintext token to a DNS-resolved non-loopback address.
            builder = builder.resolve("localhost", SocketAddr::from(([127, 0, 0, 1], 0)));
        }
        let response = builder
            .build()
            .ok()?
            .get(url)
            .bearer_auth(self.token.expose_secret())
            .send()
            .ok()?;
        response.status().is_success().then_some(response)
    }

    /// Send a changed quality without holding up the frames.
    fn reconfigure(&self, config: FramesConfig) {
        let (endpoint, token, id) = (self.endpoint.clone(), self.token.clone(), self.id.clone());
        let _ = std::thread::Builder::new()
            .name("serabot-frames-config".into())
            .spawn(move || {
                // Best effort: the next change sends the whole setting again.
                if let Ok(client) = ApiClient::new(endpoint, token) {
                    let _ = client.browser_frames_config(&id, config);
                }
            });
    }

    fn stream(&self) {
        let mut quality = Adaptive::new(Instant::now());
        let mut sent = quality.config(self.human.load(Ordering::SeqCst));
        let Some(response) = self.open(sent) else {
            return;
        };
        // A blocking read cannot time out, so a helper thread reads and this
        // loop watches the clock and the stop flag.
        let (chunks, incoming) = mpsc::sync_channel::<Vec<u8>>(8);
        let reading = std::thread::Builder::new()
            .name("serabot-frames-read".into())
            .spawn(move || {
                let mut response = response;
                let mut chunk = vec![0u8; READ_CHUNK];
                loop {
                    match response.read(&mut chunk) {
                        Ok(0) => return,
                        Ok(read) => {
                            if chunks.send(chunk[..read].to_vec()).is_err() {
                                return;
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::Interrupted => {}
                        Err(_) => return,
                    }
                }
            });
        if reading.is_err() {
            return;
        }
        let mut parser = SseParser::with_limit(MAX_FRAME_EVENT);
        let mut pending: Vec<u8> = Vec::new();
        let mut last_bytes = Instant::now();
        let mut live = false;
        while !self.stop.load(Ordering::SeqCst) {
            match incoming.recv_timeout(STOP_POLL) {
                Ok(bytes) => {
                    last_bytes = Instant::now();
                    pending.extend_from_slice(&bytes);
                    // Keep a character split across two reads for the next one.
                    let valid = match std::str::from_utf8(&pending) {
                        Ok(text) => text.len(),
                        Err(error) if error.error_len().is_none() => error.valid_up_to(),
                        Err(_) => return,
                    };
                    let rest = pending.split_off(valid);
                    let text = String::from_utf8(std::mem::replace(&mut pending, rest))
                        .unwrap_or_default();
                    for event in parser.feed(&text) {
                        match event.event.as_deref() {
                            Some("frame") => {
                                quality.frame(event.data.len(), Instant::now());
                                let Some((tab, w, h, jpeg)) = decode_frame(&event.data) else {
                                    // A 0.74.37 server sends bare base64
                                    // here: end the stream and poll instead.
                                    if live {
                                        continue;
                                    }
                                    return;
                                };
                                if self.stop.load(Ordering::SeqCst) {
                                    return;
                                }
                                self.store.put(&self.id, tab, w, h, jpeg);
                                if !live {
                                    live = true;
                                    self.emit(StreamUpdate::Live(self.id.clone()));
                                }
                            }
                            Some("state") => {
                                if let Some(state) = LiveState::parse(&event.data) {
                                    self.emit(StreamUpdate::State(
                                        self.id.clone(),
                                        Box::new(state),
                                    ));
                                }
                            }
                            Some("skip") => quality.skipped(Instant::now()),
                            _ => {}
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if last_bytes.elapsed() >= IDLE_TIMEOUT {
                        return;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            quality.tick(Instant::now());
            let wanted = quality.config(self.human.load(Ordering::SeqCst));
            if wanted != sent {
                sent = wanted;
                self.reconfigure(wanted);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener};

    #[test]
    fn quality_depends_on_who_drives_and_follows_the_link() {
        let t0 = Instant::now();
        let mut quality = Adaptive::new(t0);
        let bot = quality.config(false);
        assert_eq!((bot.q, bot.every), (45, 2));
        let human = quality.config(true);
        assert_eq!((human.q, human.every), (65, 1));
        quality.skipped(t0);
        let lower = quality.config(true);
        assert!(lower.q < 65 && lower.max_w < human.max_w && lower.every > 1);
        // A burst of skips costs one step.
        quality.skipped(t0 + Duration::from_millis(100));
        assert_eq!(quality.config(true), lower);
        quality.tick(t0 + Duration::from_secs(4));
        assert_eq!(quality.config(true), lower, "not calm for long enough");
        quality.tick(t0 + Duration::from_secs(6));
        assert_eq!(quality.config(true), human);
        // A heavy stream steps down too, never past the last level.
        let mut now = t0 + Duration::from_secs(10);
        quality.tick(now);
        for _ in 0..10 {
            now += MEASURE;
            quality.frame(HIGH_BYTES_PER_SEC * 3, now);
        }
        let floor = quality.config(false);
        assert_eq!((floor.q, floor.max_w, floor.every), (20, 960, 4));
    }

    #[test]
    fn frames_must_be_jpegs_of_a_sane_size() {
        let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 1]);
        let good = format!(r#"{{"seq":1,"tab":"t1","w":800,"h":600,"dpr":2,"jpeg":"{jpeg}"}}"#);
        let (tab, w, h, bytes) = decode_frame(&good).unwrap();
        assert_eq!((tab.as_str(), w, h, bytes.len()), ("t1", 800, 600, 4));
        assert!(decode_frame(&good.replace("800", "0")).is_none());
        assert!(decode_frame(r#"{"w":1,"h":1,"jpeg":"aGVsbG8="}"#).is_none());
        let state = LiveState::parse(
            r#"{"loading":true,"controller":"user","cursor":"pointer",
            "dialog":{"id":"d1","kind":"prompt","message":"Name?","default_prompt":"x"},
            "download":{"id":"../x","filename":"a","host":"h"}}"#,
        )
        .unwrap();
        assert!(state.loading && state.dialog.is_some() && state.download.is_none());
    }

    fn credentials(port: u16) -> Credentials {
        Credentials {
            endpoint: Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            token: SecretString::new("a".repeat(32)),
        }
    }

    fn serve(response: String) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let _ = socket.read(&mut request);
            let _ = socket.write_all(response.as_bytes());
        });
        port
    }

    fn collect(streams: &mut FrameStreams, until: usize) -> Vec<StreamUpdate> {
        let started = Instant::now();
        let mut updates = Vec::new();
        while updates.len() < until && started.elapsed() < Duration::from_secs(10) {
            match streams.try_recv(Instant::now()) {
                Some(update) => updates.push(update),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        updates
    }

    #[test]
    fn a_stream_stores_frames_reports_state_and_waits_before_retrying() {
        let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 1]);
        let body = format!(
            ": ping\n\nevent: frame\ndata: {{\"tab\":\"t1\",\"w\":640,\"h\":480,\"jpeg\":\"{jpeg}\"}}\n\n\
             event: state\ndata: {{\"loading\":false,\"tabs_rev\":3}}\n\n"
        );
        let port = serve(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        ));
        let store = FrameStore::default();
        let mut streams = FrameStreams::new(store.clone(), Arc::default());
        let t0 = Instant::now();
        assert_eq!(
            streams.sync(Some("default"), true, &credentials(port), t0),
            None
        );
        let updates = collect(&mut streams, 3);
        assert_eq!(updates[0], StreamUpdate::Live("default".into()));
        assert!(matches!(&updates[1], StreamUpdate::State(_, s) if s.tabs_rev == 3));
        assert_eq!(updates[2], StreamUpdate::Down("default".into()));
        assert_eq!(store.get("default").unwrap().width, 640);
        // Held back until the retry time, then started again.
        streams.sync(Some("default"), true, &credentials(port), Instant::now());
        assert!(!streams.is_running());
        let later = Instant::now() + RETRY_EVERY;
        streams.sync(Some("default"), true, &credentials(port), later);
        assert!(streams.is_running());
        assert_eq!(
            streams.sync(None, true, &credentials(port), later),
            Some("default".into())
        );
    }

    #[test]
    fn an_older_server_reports_the_stream_down() {
        for response in [
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
             event: frame\ndata: /9j/AQ==\n\n",
        ] {
            let mut streams = FrameStreams::new(FrameStore::default(), Arc::default());
            let port = serve(response.into());
            streams.sync(Some("default"), false, &credentials(port), Instant::now());
            assert_eq!(
                collect(&mut streams, 1),
                vec![StreamUpdate::Down("default".into())]
            );
        }
    }
}
