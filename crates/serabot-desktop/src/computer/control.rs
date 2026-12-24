//! One computer control session on this PC.
//!
//! The person starts it here, for one bot, view only or control, for 5, 15 or
//! 30 minutes. It is held in memory only and ends on Stop, when the time is up,
//! on sign-out, when the app closes, or when DeskDive ends. Every relayed
//! request is checked again here, whatever the server says.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::install::{self, InstallStatus};
use super::mcp::{self, McpClient, McpError};

/// The `root` of relayed computer requests.
pub const RELAY_ROOT: &str = "computer";
/// Session lengths the person can choose.
pub const MINUTES: [u32; 3] = [5, 15, 30];
pub const MAX_ACTIONS: u32 = 120;
pub const MAX_OBSERVATIONS: u32 = 120;
const MAX_TEXT_CHARS: usize = 2000;
const MAX_WAIT_MS: u64 = 5000;
const EDGE_RANGE: std::ops::RangeInclusive<u64> = 640..=1600;
const DEFAULT_EDGE: u64 = 1280;
/// Scroll steps the server allows, and the most DeskDive v0.4.2 does at once.
const MAX_SCROLL: i32 = 100;
const DESKDIVE_SCROLL: i32 = 20;
/// Actions kept for the "last actions" list.
const MAX_RECENT: usize = 10;
/// The server waits 30 s for an answer. Answering before that means it never
/// gives up on an action that is still about to run.
const CALL_BUDGET: Duration = Duration::from_secs(25);
/// An action is not started with less than this left.
const MIN_BUDGET: Duration = Duration::from_secs(2);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const MONITOR_STEP: Duration = Duration::from_millis(500);
/// Largest answer text. The server refuses more than about 1.4 MB.
const MAX_ANSWER_BYTES: usize = 1_350_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlMode {
    View,
    Control,
}

impl ControlMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Control => "control",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::View => "View only",
            Self::Control => "Control",
        }
    }
}

/// Where DeskDive stands, in the words the server knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveState {
    Ready,
    /// Someone used the mouse or keyboard. Only DeskDive's own panel resumes.
    Paused,
    /// A Confirm card is open on the PC.
    Reviewing,
    Stopped,
}

impl LiveState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Paused => "paused",
            Self::Reviewing => "reviewing",
            Self::Stopped => "stopped",
        }
    }

    /// DeskDive v0.4.2 `SessionState`. Unknown names count as paused, so a
    /// surprise never reads as "ready".
    fn from_deskdive(state: &str) -> Self {
        match state {
            "ready" | "listening" | "running" => Self::Ready,
            "reviewing" => Self::Reviewing,
            "terminated" => Self::Stopped,
            _ => Self::Paused,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Ready,
            1 => Self::Paused,
            2 => Self::Reviewing,
            _ => Self::Stopped,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartRequest {
    /// Bot id, as the server knows it.
    pub bot: String,
    /// The name the person reads.
    pub bot_label: String,
    pub mode: ControlMode,
    pub minutes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// Stop on this PC.
    User,
    /// `pc_stop` from the server, for example Stop on the phone.
    Remote,
    Expired,
    /// `Esc Esc` or DeskDive's own menu.
    DeskDive,
    Crashed,
    NotAnswering,
    ServerRefused,
    SignedOut,
    AppExit,
}

/// One sentence under the card. `error` picks the tone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
}

impl EndReason {
    fn notice(self) -> Option<Notice> {
        let (text, error) = match self {
            Self::User => ("Stopped. The bot can no longer see or use this PC.", false),
            Self::Remote => ("Stopped from another device or by the server.", false),
            Self::Expired => ("The time was up, so the session ended.", false),
            Self::DeskDive => (
                "DeskDive was stopped on this PC, so the session ended.",
                false,
            ),
            Self::Crashed => (
                "DeskDive closed unexpectedly, so the session ended. Press Start to begin a new one.",
                true,
            ),
            Self::NotAnswering => (
                "DeskDive stopped answering, so the session ended. Press Start to begin a new one.",
                true,
            ),
            Self::ServerRefused => (
                "The server did not accept computer control, so the session ended. Update the server, then try again.",
                true,
            ),
            Self::SignedOut | Self::AppExit => return None,
        };
        Some(Notice {
            text: text.into(),
            error,
        })
    }
}

/// What each poll tells the server while a session is live.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PollView {
    pub bot: String,
    pub mode: &'static str,
    pub expires_in_secs: u64,
    pub state: &'static str,
}

impl PollView {
    /// True when both describe the same session in the same state. The
    /// countdown does not count.
    pub fn same_state(&self, other: &Self) -> bool {
        self.bot == other.bot && self.mode == other.mode && self.state == other.state
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallView {
    /// Not a Windows PC.
    Unsupported,
    Checking,
    NotInstalled,
    Downloading(u8),
    Installed,
    /// The program changed since it was installed.
    Changed,
    Removing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveView {
    pub bot: String,
    pub bot_label: String,
    pub mode: ControlMode,
    pub state: LiveState,
    pub remaining_secs: u64,
}

impl LiveView {
    /// "4:07".
    pub fn countdown(&self) -> String {
        format!(
            "{}:{:02}",
            self.remaining_secs / 60,
            self.remaining_secs % 60
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PhaseView {
    Idle,
    Starting,
    Live(LiveView),
    Stopping,
}

/// Kind and outcome only. Never what was typed, or where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentAction {
    pub id: u32,
    pub label: &'static str,
    pub outcome: &'static str,
    pub failed: bool,
    /// Whole minutes since it happened.
    pub minutes_ago: u64,
}

impl RecentAction {
    pub fn age(&self) -> String {
        match self.minutes_ago {
            0 => "just now".into(),
            1 => "1 minute ago".into(),
            n => format!("{n} minutes ago"),
        }
    }
}

/// Everything the UI draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub install: InstallView,
    pub phase: PhaseView,
    pub notice: Option<Notice>,
    /// Newest first.
    pub recent: Vec<RecentAction>,
}

struct Live {
    request: StartRequest,
    client: McpClient,
    ends_at: Instant,
    /// The same moment on the wall clock: whichever comes first ends it, so
    /// neither sleep nor a clock change makes a session longer.
    ends_at_clock: SystemTime,
    state: AtomicU8,
    ended: AtomicBool,
    actions: AtomicU32,
    observations: AtomicU32,
    /// One observe or act at a time.
    turn: Mutex<()>,
}

impl Live {
    fn remaining(&self) -> Duration {
        let steady = self.ends_at.saturating_duration_since(Instant::now());
        let clock = self
            .ends_at_clock
            .duration_since(SystemTime::now())
            .unwrap_or_default();
        steady.min(clock)
    }

    fn state(&self) -> LiveState {
        LiveState::from_u8(self.state.load(Ordering::SeqCst))
    }
}

enum Phase {
    Idle,
    Starting(Arc<AtomicBool>),
    Live(Arc<Live>),
    Stopping,
}

struct Recorded {
    id: u32,
    at: Instant,
    label: &'static str,
    outcome: &'static str,
    failed: bool,
}

type Launcher = Box<dyn Fn(ControlMode) -> Result<McpClient, String> + Send + Sync>;

struct Shared {
    root: Option<PathBuf>,
    supported: bool,
    launcher: Launcher,
    install: Mutex<InstallView>,
    phase: Mutex<Phase>,
    notice: Mutex<Option<Notice>>,
    recent: Mutex<VecDeque<Recorded>>,
    next_action: AtomicU32,
    revision: Mutex<u64>,
    changed: Condvar,
}

/// Handle to computer control on this PC. Clones share it.
#[derive(Clone)]
pub struct Computer {
    shared: Arc<Shared>,
}

impl PartialEq for Computer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

impl Default for Computer {
    fn default() -> Self {
        Self::new()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Check the program, write its settings and start it.
fn launch_installed(root: Option<&PathBuf>, mode: ControlMode) -> Result<McpClient, String> {
    const DAEMON: &str = "DeskDive is already running on this PC on its own, so SeraBot cannot set its limits. Quit it from its tray icon, then press Start again.";
    let root = root.ok_or("Windows did not say where app data is kept. Restart SeraBot.")?;
    let exe = install::verified_exe(root).map_err(|status| match status {
        InstallStatus::NotInstalled => "DeskDive is not installed. Press Install first.",
        _ => "DeskDive changed since SeraBot installed it, so it was not started. Remove it, then install it again.",
    })?;
    let daemon = || {
        mcp::daemon_running().map_err(|_| {
            "SeraBot could not check whether DeskDive is already running. Restart SeraBot and try again."
        })
    };
    if daemon()? {
        return Err(DAEMON.into());
    }
    let config = super::config::write(root, mode).map_err(
        |_| "SeraBot could not write DeskDive's settings. Check the free disk space and try again.",
    )?;
    let client = mcp::launch(&exe.path, &config)?;
    // One that appeared in between would have been used instead of the settings.
    if !matches!(daemon(), Ok(false)) {
        client.shutdown();
        return Err(DAEMON.into());
    }
    Ok(client)
}

impl Computer {
    /// Idle, with no disk or network access until something is asked for.
    pub fn new() -> Self {
        let root = install::default_root();
        let launch_root = root.clone();
        Self::build(
            root,
            cfg!(windows),
            Box::new(move |mode| launch_installed(launch_root.as_ref(), mode)),
        )
    }

    fn build(root: Option<PathBuf>, supported: bool, launcher: Launcher) -> Self {
        Self {
            shared: Arc::new(Shared {
                root,
                supported,
                launcher,
                install: Mutex::new(if supported {
                    InstallView::Checking
                } else {
                    InstallView::Unsupported
                }),
                phase: Mutex::new(Phase::Idle),
                notice: Mutex::new(None),
                recent: Mutex::new(VecDeque::new()),
                next_action: AtomicU32::new(0),
                revision: Mutex::new(0),
                changed: Condvar::new(),
            }),
        }
    }

    fn bump(&self) {
        *lock(&self.shared.revision) += 1;
        self.shared.changed.notify_all();
    }

    /// Wait until something changed since `seen`, or `limit` passed. Returns
    /// the revision to pass next time.
    pub fn wait_change(&self, seen: u64, limit: Duration) -> u64 {
        let guard = lock(&self.shared.revision);
        let (guard, _) = self
            .shared
            .changed
            .wait_timeout_while(guard, limit, |revision| *revision == seen)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard
    }

    fn set_notice(&self, notice: Option<Notice>) {
        *lock(&self.shared.notice) = notice;
        self.bump();
    }

    fn set_error(&self, text: String) {
        self.set_notice(Some(Notice { text, error: true }));
    }

    pub fn clear_notice(&self) {
        self.set_notice(None);
    }

    // -- Install ------------------------------------------------------------

    fn set_install(&self, view: InstallView) {
        let mut install = lock(&self.shared.install);
        if *install != view {
            *install = view;
            drop(install);
            self.bump();
        }
    }

    fn checked_install(&self) -> InstallView {
        match self.shared.root.as_deref().map(install::status) {
            Some(InstallStatus::Installed) => InstallView::Installed,
            Some(InstallStatus::Changed) => InstallView::Changed,
            Some(InstallStatus::NotInstalled) | None => InstallView::NotInstalled,
        }
    }

    /// Look at the disk again, off the UI thread.
    pub fn refresh_install(&self) {
        if !self.shared.supported
            || matches!(
                *lock(&self.shared.install),
                InstallView::Downloading(_) | InstallView::Removing
            )
        {
            return;
        }
        let computer = self.clone();
        let _ = std::thread::Builder::new()
            .name("serabot-deskdive-check".into())
            .spawn(move || {
                let view = computer.checked_install();
                // An install that began meanwhile owns the state now.
                if !matches!(
                    *lock(&computer.shared.install),
                    InstallView::Downloading(_) | InstallView::Removing
                ) {
                    computer.set_install(view);
                }
            });
    }

    /// Claim the install state for a change. False while one runs, or while a
    /// session uses the program.
    fn begin_install_change(&self, next: InstallView) -> bool {
        if !self.shared.supported || !matches!(*lock(&self.shared.phase), Phase::Idle) {
            return false;
        }
        let mut install = lock(&self.shared.install);
        if matches!(
            *install,
            InstallView::Downloading(_) | InstallView::Removing
        ) {
            return false;
        }
        *install = next;
        drop(install);
        self.set_notice(None);
        true
    }

    /// Download and unpack the pinned release. The person asked for it.
    pub fn install(&self) {
        self.change_install(InstallView::Downloading(0), |computer, root| {
            install::install(root, &|percent| {
                computer.set_install(InstallView::Downloading(percent));
            })?;
            Ok("DeskDive is installed. Press Start when you want a bot to use this PC.")
        });
    }

    pub fn uninstall(&self) {
        self.change_install(InstallView::Removing, |_, root| {
            install::uninstall(root)?;
            Ok("DeskDive was removed from this PC.")
        });
    }

    fn change_install(
        &self,
        during: InstallView,
        work: impl FnOnce(&Self, &std::path::Path) -> Result<&'static str, install::InstallError>
        + Send
        + 'static,
    ) {
        if !self.begin_install_change(during) {
            return;
        }
        let computer = self.clone();
        let spawned = std::thread::Builder::new()
            .name("serabot-deskdive-install".into())
            .spawn(move || {
                let outcome = match computer.shared.root.as_deref() {
                    Some(root) => work(&computer, root),
                    None => Err(install::InstallError::Storage),
                };
                computer.set_install(computer.checked_install());
                computer.set_notice(Some(match outcome {
                    Ok(text) => Notice {
                        text: text.into(),
                        error: false,
                    },
                    Err(error) => Notice {
                        text: error.to_string(),
                        error: true,
                    },
                }));
            });
        if spawned.is_err() {
            self.set_install(self.checked_install());
            self.set_error("Windows could not start the change. Try again.".into());
        }
    }

    // -- Session ------------------------------------------------------------

    /// Start a session. The person pressed Start on this PC; nothing else may
    /// call this. The result shows up in [`Self::snapshot`].
    pub fn start(&self, request: StartRequest) {
        if !self.shared.supported {
            return;
        }
        if request.bot.trim().is_empty() || !MINUTES.contains(&request.minutes) {
            self.set_error("Choose a bot and how long it may use this PC.".into());
            return;
        }
        if matches!(
            *lock(&self.shared.install),
            InstallView::Downloading(_) | InstallView::Removing
        ) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        {
            let mut phase = lock(&self.shared.phase);
            if !matches!(*phase, Phase::Idle) {
                return;
            }
            *phase = Phase::Starting(Arc::clone(&cancelled));
        }
        lock(&self.shared.recent).clear();
        self.set_notice(None);
        let computer = self.clone();
        let spawned = std::thread::Builder::new()
            .name("serabot-deskdive".into())
            .spawn(move || computer.run(request, &cancelled));
        if spawned.is_err() {
            *lock(&self.shared.phase) = Phase::Idle;
            self.set_error("Windows could not start the session. Try again.".into());
        }
    }

    /// Body of the session thread: launch, then watch until it ends.
    fn run(&self, request: StartRequest, cancelled: &AtomicBool) {
        let client = match (self.shared.launcher)(request.mode) {
            Ok(client) => client,
            Err(message) => {
                *lock(&self.shared.phase) = Phase::Idle;
                if !cancelled.load(Ordering::SeqCst) {
                    self.set_error(message);
                }
                // A program that changed on disk shows up as such.
                self.refresh_install();
                self.bump();
                return;
            }
        };
        let length = Duration::from_secs(u64::from(request.minutes) * 60);
        let live = Arc::new(Live {
            request,
            client,
            ends_at: Instant::now() + length,
            ends_at_clock: SystemTime::now() + length,
            state: AtomicU8::new(LiveState::Ready as u8),
            ended: AtomicBool::new(false),
            actions: AtomicU32::new(0),
            observations: AtomicU32::new(0),
            turn: Mutex::new(()),
        });
        {
            let mut phase = lock(&self.shared.phase);
            if cancelled.load(Ordering::SeqCst) {
                drop(phase);
                live.client.shutdown();
                *lock(&self.shared.phase) = Phase::Idle;
                self.bump();
                return;
            }
            *phase = Phase::Live(Arc::clone(&live));
        }
        self.bump();
        self.monitor(&live);
    }

    /// Notice expiry, a stop or pause made in DeskDive, and a dead child.
    fn monitor(&self, live: &Arc<Live>) {
        let mut steps = 0u32;
        while !live.ended.load(Ordering::SeqCst) {
            if live.remaining().is_zero() {
                return self.end(EndReason::Expired);
            }
            if let Some(reason) = live.client.closed() {
                return self.end(closed_reason(&reason));
            }
            // DeskDive answers in order, so do not queue behind an action.
            if steps.is_multiple_of(4)
                && let Ok(_turn) = live.turn.try_lock()
            {
                match live
                    .client
                    .tool("session_status", json!({}), STATUS_TIMEOUT)
                {
                    Ok(result) => {
                        if let Some(state) = payload(&result)["state"].as_str() {
                            self.set_state(live, LiveState::from_deskdive(state));
                        }
                    }
                    Err(McpError::Timeout) => return self.end(EndReason::NotAnswering),
                    Err(_) => {}
                }
            }
            steps = steps.wrapping_add(1);
            std::thread::sleep(MONITOR_STEP.min(live.remaining()));
        }
    }

    fn set_state(&self, live: &Arc<Live>, state: LiveState) {
        if state == LiveState::Stopped {
            self.end_live(live, EndReason::DeskDive);
        } else if live.state.swap(state as u8, Ordering::SeqCst) != state as u8 {
            self.bump();
        }
    }

    /// End the session, whatever it is doing. Returns at once; the process is
    /// closed in the background. Does nothing without a session.
    pub fn end(&self, reason: EndReason) {
        let mut phase = lock(&self.shared.phase);
        match &*phase {
            Phase::Idle | Phase::Stopping => return,
            Phase::Starting(cancelled) => {
                cancelled.store(true, Ordering::SeqCst);
                *phase = Phase::Stopping;
                drop(phase);
                self.set_notice(reason.notice());
            }
            Phase::Live(live) => {
                let live = Arc::clone(live);
                live.ended.store(true, Ordering::SeqCst);
                live.state.store(LiveState::Stopped as u8, Ordering::SeqCst);
                *phase = Phase::Stopping;
                drop(phase);
                self.set_notice(reason.notice());
                let computer = self.clone();
                let closing = Arc::clone(&live);
                let finish = move || {
                    closing.client.shutdown();
                    *lock(&computer.shared.phase) = Phase::Idle;
                    computer.bump();
                };
                let spawned = std::thread::Builder::new()
                    .name("serabot-deskdive-end".into())
                    .spawn(finish);
                if spawned.is_err() {
                    live.client.shutdown();
                    *lock(&self.shared.phase) = Phase::Idle;
                    self.bump();
                }
            }
        }
    }

    /// End this session, unless a newer one has taken its place.
    fn end_live(&self, live: &Arc<Live>, reason: EndReason) {
        if !live.ended.load(Ordering::SeqCst) {
            self.end(reason);
        }
    }

    /// End and wait until the process is gone, for the app closing. Bounded.
    pub fn end_and_wait(&self, reason: EndReason) {
        self.end(reason);
        let end = Instant::now() + Duration::from_secs(4);
        let mut seen = 0;
        while !matches!(*lock(&self.shared.phase), Phase::Idle) && Instant::now() < end {
            seen = self.wait_change(seen, Duration::from_millis(100));
        }
    }

    fn live(&self) -> Option<Arc<Live>> {
        match &*lock(&self.shared.phase) {
            Phase::Live(live) => Some(Arc::clone(live)),
            _ => None,
        }
    }

    /// What to send with a poll. `None` means the key must be left out.
    pub fn poll_view(&self) -> Option<PollView> {
        let live = self.live()?;
        let remaining = live.remaining();
        (!remaining.is_zero()).then(|| PollView {
            bot: live.request.bot.clone(),
            mode: live.request.mode.as_str(),
            expires_in_secs: remaining.as_secs().max(1),
            state: live.state().as_str(),
        })
    }

    pub fn is_live(&self) -> bool {
        self.live().is_some()
    }

    pub fn snapshot(&self) -> Snapshot {
        let phase = match &*lock(&self.shared.phase) {
            Phase::Idle => PhaseView::Idle,
            Phase::Starting(_) => PhaseView::Starting,
            Phase::Stopping => PhaseView::Stopping,
            Phase::Live(live) => PhaseView::Live(LiveView {
                bot: live.request.bot.clone(),
                bot_label: live.request.bot_label.clone(),
                mode: live.request.mode,
                state: live.state(),
                remaining_secs: live.remaining().as_millis().div_ceil(1000) as u64,
            }),
        };
        Snapshot {
            install: lock(&self.shared.install).clone(),
            phase,
            notice: lock(&self.shared.notice).clone(),
            recent: lock(&self.shared.recent)
                .iter()
                .map(|entry| RecentAction {
                    id: entry.id,
                    label: entry.label,
                    outcome: entry.outcome,
                    failed: entry.failed,
                    minutes_ago: entry.at.elapsed().as_secs() / 60,
                })
                .collect(),
        }
    }

    fn record(&self, label: &'static str, outcome: &'static str, failed: bool) {
        let mut recent = lock(&self.shared.recent);
        recent.push_front(Recorded {
            id: self.shared.next_action.fetch_add(1, Ordering::Relaxed),
            at: Instant::now(),
            label,
            outcome,
            failed,
        });
        recent.truncate(MAX_RECENT);
        drop(recent);
        self.bump();
    }

    // -- Relayed requests ---------------------------------------------------

    /// Answer one relayed request with `root = "computer"`. Blocks for up to
    /// 25 s, so never call it on the thread that polls: `pc_stop` arrives there.
    pub fn handle(&self, op: &str, args: &Value) -> Result<String, String> {
        let end = Instant::now() + CALL_BUDGET;
        match op {
            "pc_stop" => {
                self.end(EndReason::Remote);
                Ok(json!({"status": "stopped"}).to_string())
            }
            "pc_observe" => self.observe(args, end),
            "pc_act" => {
                let (status, detail) = self.act(args, end);
                Ok(json!({"status": status, "detail": detail}).to_string())
            }
            _ => Err("unknown operation".into()),
        }
    }

    /// The live session, if this request may use it.
    fn admit(&self, args: &Value) -> Result<Arc<Live>, String> {
        let live = self
            .live()
            .ok_or("Computer control is off on this PC. The person can start it there, in SeraBot under Settings, Computer control.")?;
        if live.remaining().is_zero() {
            self.end_live(&live, EndReason::Expired);
            return Err("The computer control session is over because its time was up. The person can start a new one on the PC.".into());
        }
        // The server binds the session to its bot. When it also names the bot
        // that is asking, that has to match as well.
        match args.get("bot") {
            None | Some(Value::Null) => {}
            Some(Value::String(bot)) if *bot == live.request.bot => {}
            Some(_) => {
                return Err(format!(
                    "Computer control is on for {}, not for you",
                    live.request.bot
                ));
            }
        }
        Ok(live)
    }

    /// Wait for the previous request to finish, but keep enough time to run.
    fn take_turn(live: &Live, end: Instant) -> Result<MutexGuard<'_, ()>, String> {
        loop {
            if live.ended.load(Ordering::SeqCst) {
                return Err(STOPPED.into());
            }
            match live.turn.try_lock() {
                Ok(turn) => return Ok(turn),
                Err(std::sync::TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            if end.saturating_duration_since(Instant::now()) < MIN_BUDGET {
                return Err(
                    "Another action is still running on the PC. Wait, then try again.".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn observe(&self, args: &Value, end: Instant) -> Result<String, String> {
        let live = self.admit(args)?;
        let _turn = Self::take_turn(&live, end)?;
        if live.observations.fetch_add(1, Ordering::SeqCst) >= MAX_OBSERVATIONS {
            return Err(format!(
                "This session reached its limit of {MAX_OBSERVATIONS} looks at the screen. The person can start a new one on the PC."
            ));
        }
        let mut edge = args["max_edge"]
            .as_u64()
            .unwrap_or(DEFAULT_EDGE)
            .clamp(*EDGE_RANGE.start(), *EDGE_RANGE.end());
        let outcome = loop {
            let answer = live.client.tool(
                "desktop_observe",
                json!({"max_size": [edge, edge]}),
                end.saturating_duration_since(Instant::now()),
            );
            let text = match answer {
                Ok(result) => match frame_answer(&result) {
                    Ok(frame) => frame.to_string(),
                    Err(message) => break Err(message),
                },
                Err(error) => {
                    let (_, detail) = self.explain(&live, &error);
                    break Err(detail);
                }
            };
            if text.len() <= MAX_ANSWER_BYTES {
                break Ok(text);
            }
            // A busy screen can be too big to send. Ask for a smaller picture.
            if edge == *EDGE_RANGE.start() {
                break Err("The picture of the screen is too big to send. Close some windows, then try again.".into());
            }
            edge = (edge * 3 / 4).max(*EDGE_RANGE.start());
        };
        match &outcome {
            Ok(_) => self.record("Looked at the screen", "done", false),
            Err(_) => self.record("Looked at the screen", "failed", true),
        }
        outcome
    }

    fn act(&self, args: &Value, end: Instant) -> (&'static str, String) {
        let live = match self.admit(args) {
            Ok(live) => live,
            Err(message) => return ("refused", message),
        };
        if live.request.mode == ControlMode::View {
            return (
                "refused",
                "This session is view only. The person can start one with control on the PC."
                    .into(),
            );
        }
        let action = match args
            .get("action")
            .ok_or_else(|| "The action is missing.".to_owned())
            .and_then(Action::parse)
        {
            Ok(action) => action,
            Err(message) => return ("refused", message),
        };
        let _turn = match Self::take_turn(&live, end) {
            Ok(turn) => turn,
            Err(message) => return ("refused", message),
        };
        // Time passed while waiting.
        if live.remaining().is_zero() {
            self.end_live(&live, EndReason::Expired);
            return (
                "refused",
                "The computer control session is over because its time was up.".into(),
            );
        }
        if live.actions.fetch_add(1, Ordering::SeqCst) >= MAX_ACTIONS {
            return (
                "refused",
                format!(
                    "This session reached its limit of {MAX_ACTIONS} actions. The person can start a new one on the PC."
                ),
            );
        }
        let answer = live.client.tool(
            "desktop_act",
            json!({"action": action.to_deskdive()}),
            end.saturating_duration_since(Instant::now()),
        );
        let (status, detail) = match answer {
            Ok(result) => {
                let (status, detail) = act_answer(&result);
                (status, format!("{detail}{}", action.shortfall()))
            }
            Err(error) => self.explain(&live, &error),
        };
        if status == "reviewing" {
            self.set_state(&live, LiveState::Reviewing);
        }
        let (outcome, failed) = outcome_label(status);
        self.record(action.label(), outcome, failed);
        (status, detail)
    }

    /// Turn a failed call into a status and a sentence, and keep the session
    /// state in step with it.
    fn explain(&self, live: &Arc<Live>, error: &McpError) -> (&'static str, String) {
        match error {
            McpError::Rpc {
                state: Some(state), ..
            } if state != "busy" => {
                let state = LiveState::from_deskdive(state);
                self.set_state(live, state);
                match state {
                    LiveState::Reviewing => (
                        "reviewing",
                        "DeskDive is waiting for the person to confirm on the PC. Nothing else runs until then.".into(),
                    ),
                    LiveState::Stopped => ("refused", STOPPED.into()),
                    LiveState::Ready | LiveState::Paused => (
                        "refused",
                        "Computer control is paused because someone used the mouse or keyboard on the PC. Only the person can resume it, in DeskDive's panel.".into(),
                    ),
                }
            }
            McpError::Rpc { state: Some(_), .. } => (
                "refused",
                "Another program is using DeskDive right now. Wait, then try again.".into(),
            ),
            McpError::Rpc { code, message, .. } => (
                if *code == -32602 { "refused" } else { "failed" },
                clean(message, 300),
            ),
            McpError::Timeout => (
                "failed",
                "DeskDive did not answer in time. The action may still have happened, so look at the screen before trying again.".into(),
            ),
            McpError::Closed | McpError::TooLarge | McpError::Protocol => {
                if live.ended.load(Ordering::SeqCst) {
                    (
                        "failed",
                        format!("{STOPPED} The last action may already have happened."),
                    )
                } else {
                    self.end_live(live, closed_reason(error));
                    (
                        "failed",
                        "DeskDive closed unexpectedly, so the session ended. The last action may already have happened.".into(),
                    )
                }
            }
        }
    }
}

const STOPPED: &str = "Computer control was stopped on the PC.";

fn closed_reason(error: &McpError) -> EndReason {
    match error {
        McpError::Timeout => EndReason::NotAnswering,
        _ => EndReason::Crashed,
    }
}

/// The JSON a tool answered with. v0.4.2 puts it in the first text item, and
/// repeats it in `structuredContent` when there is no picture.
fn payload(result: &Value) -> Value {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "text")
        .find_map(|item| serde_json::from_str(item["text"].as_str()?).ok())
        .unwrap_or_else(|| result["structuredContent"].clone())
}

/// Untrusted text for one line: no control characters, bounded.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `desktop_observe` to the answer the server expects.
fn frame_answer(result: &Value) -> Result<Value, String> {
    let unusable = || "DeskDive sent a picture that could not be read. Try again.".to_owned();
    let meta = payload(result);
    let image = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "image" && item["mimeType"] == "image/jpeg")
        .and_then(|item| item["data"].as_str())
        .ok_or_else(unusable)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image)
        .map_err(|_| unusable())?;
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(unusable());
    }
    let size = |name: &str| {
        meta[name]
            .as_u64()
            .filter(|n| (1..=20_000).contains(n))
            .ok_or_else(unusable)
    };
    let window = &meta["active_window"];
    let name = |field: &str| window[field].as_str().map(|text| clean(text, 200));
    Ok(json!({
        "width": size("width")?,
        "height": size("height")?,
        "window": name("title").unwrap_or_default(),
        "app": name("app").unwrap_or_default(),
        "observation_id": meta["observation_id"].as_u64().ok_or_else(unusable)?,
        "jpeg_base64": image,
    }))
}

/// `desktop_act` to a status and a sentence.
fn act_answer(result: &Value) -> (&'static str, String) {
    let data = payload(result);
    let reason = clean(data["reason"].as_str().unwrap_or_default(), 300);
    let or = |fallback: &str| {
        if reason.is_empty() {
            fallback.to_owned()
        } else {
            reason.clone()
        }
    };
    match data["status"].as_str().unwrap_or_default() {
        "executed" => ("executed", "Done. Nothing checked the result.".into()),
        "verified" => {
            // {"confirmed": {"reason": …}}, or contradicted, or uncertain.
            let verdict = data["verdict"]
                .as_object()
                .and_then(|verdict| verdict.iter().next())
                .map(|(kind, body)| {
                    let reason = clean(body["reason"].as_str().unwrap_or_default(), 300);
                    format!("{}: {reason}", clean(kind, 20))
                });
            ("verified", verdict.unwrap_or_else(|| "Done.".into()))
        }
        "applied_unverified" => (
            "applied_unverified",
            format!(
                "It happened, but the result was not confirmed. Look at the screen before repeating it. {reason}"
            )
            .trim_end()
            .to_owned(),
        ),
        "reviewing" => (
            "reviewing",
            "DeskDive is waiting for the person to confirm on the PC.".into(),
        ),
        "planned" => (
            "planned",
            "Nothing was done. DeskDive only planned it.".into(),
        ),
        "nack" => (
            "nack",
            or("The screen changed. Look again before acting."),
        ),
        "failed" => ("failed", or("DeskDive could not do it.")),
        _ => (
            "failed",
            "DeskDive gave an answer that could not be read. Look at the screen before trying again.".into(),
        ),
    }
}

/// Plain words for the "last actions" list.
fn outcome_label(status: &str) -> (&'static str, bool) {
    match status {
        "executed" | "verified" | "applied_unverified" => ("done", false),
        "reviewing" => ("waiting for you", false),
        "planned" => ("not done", false),
        "refused" | "nack" => ("refused", true),
        _ => ("failed", true),
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn target(self) -> Value {
        json!({"point": {"x": self.x, "y": self.y}})
    }
    fn valid(self) -> bool {
        (0.0..=1.0).contains(&self.x) && (0.0..=1.0).contains(&self.y)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

fn one() -> u8 {
    1
}

/// The actions of the wire contract, and no others.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
    },
    Move(Point),
    Drag {
        from: Point,
        to: Point,
    },
    Scroll {
        x: f64,
        y: f64,
        delta: i32,
    },
    Text(String),
    Key(Vec<String>),
    Wait {
        ms: u64,
    },
}

impl Action {
    fn parse(value: &Value) -> Result<Self, String> {
        let action: Self = serde_json::from_value(value.clone()).map_err(|_| {
            "That action is not offered. Use exactly one of click, move, drag, scroll, text, key or wait.".to_owned()
        })?;
        let off_screen = || "Points go from 0 to 1 across the last picture.".to_owned();
        match &action {
            Self::Click { x, y, count, .. } => {
                if !(Point { x: *x, y: *y }).valid() {
                    return Err(off_screen());
                }
                if !(1..=3).contains(count) {
                    return Err("A click count goes from 1 to 3.".into());
                }
            }
            Self::Move(point) if !point.valid() => return Err(off_screen()),
            Self::Drag { from, to } if !from.valid() || !to.valid() => return Err(off_screen()),
            Self::Scroll { x, y, delta } => {
                if !(Point { x: *x, y: *y }).valid() {
                    return Err(off_screen());
                }
                if *delta == 0 || !(-MAX_SCROLL..=MAX_SCROLL).contains(delta) {
                    return Err(format!(
                        "A scroll goes from -{MAX_SCROLL} to {MAX_SCROLL} and is not 0."
                    ));
                }
            }
            Self::Text(text) => {
                if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
                    return Err(format!("Text has 1 to {MAX_TEXT_CHARS} characters."));
                }
                if text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                {
                    return Err("Text cannot hold control characters. Use key for those.".into());
                }
            }
            Self::Key(keys) => {
                if !(1..=4).contains(&keys.len())
                    || keys.iter().any(|key| {
                        key.trim().is_empty()
                            || key.chars().count() > 32
                            || key.chars().any(char::is_control)
                    })
                {
                    return Err("A key press names 1 to 4 keys.".into());
                }
            }
            Self::Wait { ms } if *ms > MAX_WAIT_MS => {
                return Err(format!("A wait is at most {MAX_WAIT_MS} ms."));
            }
            Self::Move(_) | Self::Drag { .. } | Self::Wait { .. } => {}
        }
        Ok(action)
    }

    /// The `action` of v0.4.2 `desktop_act` (`src/control/mod.rs`, `Action`).
    fn to_deskdive(&self) -> Value {
        match self {
            Self::Click {
                x,
                y,
                button,
                count,
            } => json!({"click": {
                "target": Point { x: *x, y: *y }.target(),
                "button": match button {
                    Button::Left => "left",
                    Button::Right => "right",
                    Button::Middle => "middle",
                },
                "count": count,
            }}),
            Self::Move(point) => json!({"move": {"target": point.target()}}),
            Self::Drag { from, to } => {
                json!({"drag": {"from": from.target(), "to": to.target()}})
            }
            Self::Scroll { x, y, delta } => json!({"scroll": {
                "target": Point { x: *x, y: *y }.target(),
                "delta": delta.clamp(&-DESKDIVE_SCROLL, &DESKDIVE_SCROLL),
            }}),
            Self::Text(text) => json!({"text": text}),
            Self::Key(keys) => json!({"key": {"chord": keys}}),
            // A `std::time::Duration` in serde form.
            Self::Wait { ms } => {
                json!({"wait": {"secs": ms / 1000, "nanos": ms % 1000 * 1_000_000}})
            }
        }
    }

    /// What to add when DeskDive does less than was asked.
    fn shortfall(&self) -> &'static str {
        match self {
            Self::Scroll { delta, .. } if delta.abs() > DESKDIVE_SCROLL => {
                " A scroll moves at most 20 steps at a time, so this one was cut to 20."
            }
            _ => "",
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Click { .. } => "Click",
            Self::Move(_) => "Move the pointer",
            Self::Drag { .. } => "Drag",
            Self::Scroll { .. } => "Scroll",
            Self::Text(_) => "Type text",
            Self::Key(_) => "Press keys",
            Self::Wait { .. } => "Wait",
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::mcp::tests::{FakeChild, Reply, fake_child, status, tool_result};
    use super::*;

    /// A tiny JPEG header; enough to be recognised, never decoded.
    fn jpeg() -> String {
        base64::engine::general_purpose::STANDARD.encode([0xff, 0xd8, 0xff, 0xe0, 1, 2, 3])
    }

    fn observation(image: &str) -> Value {
        let meta = json!({
            "bounds": {"x": 0, "y": 0, "width": 1920, "height": 1080},
            "monitors": [],
            "active_window": {"id": "1", "title": "Notes\u{7} - draft", "app": "notes.exe", "bounds": null},
            "pointer": null, "width": 1280, "height": 720, "observation_id": 4,
            "monitor_id": null, "max_size": [1280, 1280], "roi": null, "envelope": {},
        });
        json!({
            "content": [
                {"type": "text", "text": meta.to_string()},
                {"type": "image", "mimeType": "image/jpeg", "data": image},
            ],
            "isError": false,
        })
    }

    /// The usual child: ready, observes, and executes every action.
    fn normal(name: &str, _: &Value) -> Reply {
        Reply::Result(match name {
            "session_status" => status("ready"),
            "desktop_observe" => observation(&jpeg()),
            _ => tool_result(json!({"status": "executed", "observation_id": 4}), false),
        })
    }

    /// A supported computer whose next launch hands out `child`.
    fn computer_for(child: &FakeChild) -> Computer {
        let client = Mutex::new(Some(child.client.clone()));
        Computer::build(
            None,
            true,
            Box::new(move |_| {
                let client = lock(&client).take().ok_or("no child left")?;
                client.initialize().map_err(|_| "handshake")?;
                Ok(client)
            }),
        )
    }

    fn request(mode: ControlMode) -> StartRequest {
        StartRequest {
            bot: "main".into(),
            bot_label: "Sera".into(),
            mode,
            minutes: 5,
        }
    }

    fn until(what: &str, check: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !check() {
            assert!(Instant::now() < end, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn started(child: &FakeChild, mode: ControlMode) -> Computer {
        let computer = computer_for(child);
        computer.start(request(mode));
        until("live", || computer.is_live());
        computer
    }

    /// A live computer for the poll tests in `local_folders`.
    pub(crate) fn live_computer(mode: ControlMode) -> (Computer, FakeChild) {
        let child = fake_child(normal);
        (started(&child, mode), child)
    }

    fn act(computer: &Computer, action: Value) -> Value {
        let text = computer
            .handle("pc_act", &json!({"action": action}))
            .unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn end_quietly(computer: &Computer) {
        computer.end_and_wait(EndReason::User);
        assert_eq!(computer.snapshot().phase, PhaseView::Idle);
    }

    #[test]
    fn nothing_is_sent_or_allowed_without_a_session() {
        let child = fake_child(normal);
        let computer = computer_for(&child);
        assert_eq!(computer.poll_view(), None);
        assert!(computer.handle("pc_observe", &json!({})).is_err());
        assert_eq!(act(&computer, json!({"text": "x"}))["status"], "refused");
        // A stop with nothing running is still a stop.
        assert_eq!(
            computer.handle("pc_stop", &json!({})).unwrap(),
            r#"{"status":"stopped"}"#
        );
        assert!(child.called("desktop_act").is_empty());
    }

    #[test]
    fn a_session_starts_reports_itself_and_ends() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        let view = computer.poll_view().unwrap();
        assert_eq!((view.bot.as_str(), view.mode), ("main", "control"));
        assert_eq!(view.state, "ready");
        assert!((290..=300).contains(&view.expires_in_secs));
        let PhaseView::Live(live) = computer.snapshot().phase else {
            panic!("not live");
        };
        assert_eq!(live.bot_label, "Sera");
        // A second start does nothing.
        computer.start(request(ControlMode::View));
        assert_eq!(computer.poll_view().unwrap().mode, "control");
        end_quietly(&computer);
        assert_eq!(computer.poll_view(), None);
        assert_eq!(child.called("session_stop").len(), 1);
        assert!(!computer.snapshot().notice.unwrap().error);
    }

    #[test]
    fn a_start_with_a_bad_length_or_no_bot_is_refused() {
        let child = fake_child(normal);
        let computer = computer_for(&child);
        for (bot, minutes) in [("main", 60), ("main", 0), (" ", 5)] {
            computer.start(StartRequest {
                bot: bot.into(),
                minutes,
                ..request(ControlMode::View)
            });
            assert_eq!(computer.snapshot().phase, PhaseView::Idle);
            assert!(computer.snapshot().notice.unwrap().error);
        }
    }

    #[test]
    fn a_failed_launch_shows_why() {
        let computer = Computer::build(None, true, Box::new(|_| Err("Say what to do.".into())));
        computer.start(request(ControlMode::View));
        until("notice", || computer.snapshot().notice.is_some());
        assert_eq!(computer.snapshot().notice.unwrap().text, "Say what to do.");
        assert_eq!(computer.snapshot().phase, PhaseView::Idle);
    }

    #[test]
    fn a_changed_or_missing_program_is_never_started() {
        let root = super::super::install::tests::temp_root();
        let missing = launch_installed(Some(&root), ControlMode::View)
            .err()
            .unwrap();
        assert!(missing.contains("Press Install"));
        super::super::install::tests::install_fake(&root, b"program");
        std::fs::write(install::exe_path(&root), b"other").unwrap();
        let changed = launch_installed(Some(&root), ControlMode::View)
            .err()
            .unwrap();
        assert!(changed.contains("changed since"));
        // It stopped before writing any settings.
        assert!(!root.join(super::super::config::FILE_NAME).exists());
        std::fs::remove_dir_all(root.parent().unwrap()).ok();
    }

    #[test]
    fn observe_answers_in_the_wire_shape() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::View);
        for (args, edge) in [
            (json!({}), 1280),
            (json!({"max_edge": 100}), 640),
            (json!({"max_edge": 9000}), 1600),
        ] {
            let text = computer.handle("pc_observe", &args).unwrap();
            let answer: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                answer,
                json!({
                    "width": 1280, "height": 720, "window": "Notes  - draft",
                    "app": "notes.exe", "observation_id": 4, "jpeg_base64": jpeg(),
                })
            );
            assert_eq!(
                child.called("desktop_observe").last().unwrap(),
                &json!({"max_size": [edge, edge]})
            );
        }
        end_quietly(&computer);
    }

    #[test]
    fn a_picture_that_is_too_big_is_asked_for_again_smaller() {
        let child = fake_child(|name, args| match name {
            "desktop_observe" if args["max_size"][0].as_u64() > Some(1000) => {
                let mut bytes = vec![0u8; 1_100_000];
                bytes[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
                Reply::Result(observation(
                    &base64::engine::general_purpose::STANDARD.encode(bytes),
                ))
            }
            _ => normal(name, args),
        });
        let computer = started(&child, ControlMode::View);
        assert!(computer.handle("pc_observe", &json!({})).is_ok());
        assert_eq!(
            child.called("desktop_observe"),
            [
                json!({"max_size": [1280, 1280]}),
                json!({"max_size": [960, 960]})
            ]
        );
        end_quietly(&computer);
    }

    #[test]
    fn a_picture_that_is_not_a_jpeg_is_refused() {
        for image in ["bm90IGEganBlZw==", "***"] {
            assert!(frame_answer(&observation(image)).is_err());
        }
        assert!(frame_answer(&tool_result(json!({"status": "unchanged"}), false)).is_err());
    }

    #[test]
    fn every_action_maps_to_desktop_act() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        let point = |x: f64, y: f64| json!({"point": {"x": x, "y": y}});
        let cases = [
            (
                json!({"click": {"x": 0.5, "y": 0.25, "button": "right", "count": 2}}),
                json!({"click": {"target": point(0.5, 0.25), "button": "right", "count": 2}}),
            ),
            (
                json!({"click": {"x": 0.0, "y": 1.0}}),
                json!({"click": {"target": point(0.0, 1.0), "button": "left", "count": 1}}),
            ),
            (
                json!({"move": {"x": 0.5, "y": 0.5}}),
                json!({"move": {"target": point(0.5, 0.5)}}),
            ),
            (
                json!({"drag": {"from": {"x": 0.1, "y": 0.1}, "to": {"x": 0.2, "y": 0.2}}}),
                json!({"drag": {"from": point(0.1, 0.1), "to": point(0.2, 0.2)}}),
            ),
            (
                json!({"scroll": {"x": 0.5, "y": 0.5, "delta": -3}}),
                json!({"scroll": {"target": point(0.5, 0.5), "delta": -3}}),
            ),
            (json!({"text": "hello"}), json!({"text": "hello"})),
            (
                json!({"key": ["Ctrl", "S"]}),
                json!({"key": {"chord": ["Ctrl", "S"]}}),
            ),
            (
                json!({"wait": {"ms": 1500}}),
                json!({"wait": {"secs": 1, "nanos": 500_000_000}}),
            ),
        ];
        for (ours, theirs) in &cases {
            assert_eq!(act(&computer, ours.clone())["status"], "executed", "{ours}");
            assert_eq!(
                child.called("desktop_act").last().unwrap(),
                &json!({"action": theirs})
            );
        }
        // More scroll than DeskDive takes is cut, and the bot is told.
        let long = act(
            &computer,
            json!({"scroll": {"x": 0.5, "y": 0.5, "delta": -50}}),
        );
        assert!(long["detail"].as_str().unwrap().contains("cut to 20"));
        assert_eq!(
            child.called("desktop_act").last().unwrap()["action"]["scroll"]["delta"],
            -20
        );
        act(&computer, json!({"wait": {"ms": 1500}}));
        // The list keeps kinds only.
        let recent = computer.snapshot().recent;
        assert_eq!(recent.len(), cases.len() + 2);
        assert_eq!((recent[0].label, recent[0].outcome), ("Wait", "done"));
        assert!(!format!("{recent:?}").contains("hello"));
        for n in 0..5 {
            act(&computer, json!({"wait": {"ms": n + 1}}));
        }
        assert_eq!(computer.snapshot().recent.len(), MAX_RECENT);
        end_quietly(&computer);
    }

    #[test]
    fn actions_outside_the_contract_never_reach_deskdive() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        for bad in [
            json!(null),
            json!({}),
            json!("stop"),
            json!({"open_url": "https://example.invalid"}),
            json!({"launch_app": "cmd"}),
            json!({"circle": {"center": {"x": 0.1, "y": 0.1}, "radius_px": 5}}),
            json!({"text": "a", "wait": {"ms": 1}}),
            json!({"text": ""}),
            json!({"text": "a\u{8}"}),
            json!({"text": "a".repeat(2001)}),
            json!({"key": []}),
            json!({"key": ["a", "b", "c", "d", "e"]}),
            json!({"key": [" "]}),
            json!({"wait": {"ms": 5001}}),
            json!({"move": {"x": 1.1, "y": 0.5}}),
            json!({"move": {"query": "OK button"}}),
            json!({"click": {"x": 0.5, "y": 0.5, "count": 9}}),
            json!({"click": {"x": 0.5, "y": 0.5, "button": "back"}}),
            json!({"scroll": {"x": 0.5, "y": 0.5, "delta": 0}}),
            json!({"scroll": {"x": 0.5, "y": 0.5, "delta": 101}}),
        ] {
            assert_eq!(act(&computer, bad.clone())["status"], "refused", "{bad}");
        }
        assert!(child.called("desktop_act").is_empty());
        assert!(Action::parse(&json!({"text": "é".repeat(2000)})).is_ok());
        end_quietly(&computer);
    }

    #[test]
    fn view_only_refuses_actions() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::View);
        let answer = act(&computer, json!({"text": "x"}));
        assert_eq!(answer["status"], "refused");
        assert!(answer["detail"].as_str().unwrap().contains("view only"));
        assert!(child.called("desktop_act").is_empty());
        end_quietly(&computer);
    }

    #[test]
    fn another_bot_is_refused() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        let args = json!({"bot": "analyst", "action": {"text": "x"}});
        let answer = computer.handle("pc_act", &args).unwrap();
        assert!(answer.contains("Computer control is on for main, not for you"));
        assert!(
            computer
                .handle("pc_observe", &json!({"bot": "analyst"}))
                .is_err()
        );
        assert!(
            computer
                .handle("pc_observe", &json!({"bot": "main"}))
                .is_ok()
        );
        end_quietly(&computer);
    }

    #[test]
    fn deskdive_answers_become_statuses_and_sentences() {
        for (data, failed, status, words) in [
            (
                json!({"status": "verified", "verdict": {"confirmed": {"reason": "text\nchanged"}}}),
                false,
                "verified",
                "confirmed: text changed",
            ),
            (
                json!({"status": "applied_unverified", "reason": "no evidence"}),
                false,
                "applied_unverified",
                "no evidence",
            ),
            (
                json!({"status": "reviewing"}),
                false,
                "reviewing",
                "confirm",
            ),
            (
                json!({"status": "planned", "executed": false}),
                false,
                "planned",
                "Nothing was done",
            ),
            (
                json!({"status": "nack", "reason": "stale revision"}),
                true,
                "nack",
                "stale revision",
            ),
            (
                json!({"status": "failed", "reason": "blocked"}),
                true,
                "failed",
                "blocked",
            ),
            (
                json!({"status": "surprise"}),
                false,
                "failed",
                "could not be read",
            ),
        ] {
            let (got, detail) = act_answer(&tool_result(data, failed));
            assert_eq!(got, status);
            assert!(detail.contains(words), "{detail}");
        }
    }

    #[test]
    fn a_pause_is_reported_and_a_stop_in_deskdive_ends_the_session() {
        let state = Arc::new(Mutex::new("paused"));
        let now = Arc::clone(&state);
        let child = fake_child(move |name, _| match name {
            "session_status" => Reply::Result(status(*lock(&now))),
            _ => Reply::Error(json!({
                "code": -32001, "message": "Action rejected", "data": {"state": *lock(&now)}
            })),
        });
        let computer = started(&child, ControlMode::Control);
        let answer = act(&computer, json!({"text": "x"}));
        assert_eq!(answer["status"], "refused");
        assert!(answer["detail"].as_str().unwrap().contains("paused"));
        assert_eq!(computer.poll_view().unwrap().state, "paused");
        *lock(&state) = "reviewing";
        assert_eq!(act(&computer, json!({"text": "x"}))["status"], "reviewing");
        assert_eq!(computer.poll_view().unwrap().state, "reviewing");
        // Esc Esc: the next status check ends the session.
        *lock(&state) = "terminated";
        until("ended", || !computer.is_live());
        assert!(
            computer
                .snapshot()
                .notice
                .unwrap()
                .text
                .contains("DeskDive was stopped")
        );
        end_quietly(&computer);
    }

    #[test]
    fn stop_works_while_an_action_runs() {
        let child = fake_child(|name, args| match name {
            "desktop_act" => Reply::UntilStop(tool_result(
                json!({"status": "failed", "reason": "cancelled"}),
                true,
            )),
            _ => normal(name, args),
        });
        let computer = started(&child, ControlMode::Control);
        let acting = {
            let computer = computer.clone();
            std::thread::spawn(move || act(&computer, json!({"text": "slow"})))
        };
        until("the action runs", || {
            !child.called("desktop_act").is_empty()
        });
        let asked = Instant::now();
        assert_eq!(
            computer.handle("pc_stop", &json!({})).unwrap(),
            r#"{"status":"stopped"}"#
        );
        assert!(asked.elapsed() < Duration::from_secs(1));
        assert_eq!(computer.poll_view(), None);
        let answer = acting.join().unwrap();
        assert_eq!(answer["status"], "failed");
        assert!(
            answer["detail"]
                .as_str()
                .unwrap()
                .contains("may already have happened")
        );
        until("closed", || computer.snapshot().phase == PhaseView::Idle);
        assert_eq!(child.called("session_stop").len(), 1);
    }

    #[test]
    fn a_crash_ends_the_session_with_an_error() {
        let child = fake_child(|name, args| match name {
            "desktop_act" => Reply::Exit,
            _ => normal(name, args),
        });
        let computer = started(&child, ControlMode::Control);
        assert_eq!(act(&computer, json!({"text": "x"}))["status"], "failed");
        until("ended", || computer.snapshot().phase == PhaseView::Idle);
        let notice = computer.snapshot().notice.unwrap();
        assert!(notice.error && notice.text.contains("closed unexpectedly"));
    }

    /// Replace the live session's end with one that has passed.
    fn expire(computer: &Computer) {
        let mut phase = lock(&computer.shared.phase);
        let Phase::Live(live) = &*phase else {
            panic!("not live");
        };
        let over = Live {
            request: live.request.clone(),
            client: live.client.clone(),
            ends_at: Instant::now(),
            ends_at_clock: live.ends_at_clock,
            state: AtomicU8::new(0),
            ended: AtomicBool::new(false),
            actions: AtomicU32::new(0),
            observations: AtomicU32::new(0),
            turn: Mutex::new(()),
        };
        // The old watcher must not end the replacement first.
        live.ended.store(true, Ordering::SeqCst);
        *phase = Phase::Live(Arc::new(over));
    }

    #[test]
    fn an_expired_session_refuses_and_ends() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        expire(&computer);
        assert_eq!(computer.poll_view(), None);
        let answer = act(&computer, json!({"text": "x"}));
        assert_eq!(answer["status"], "refused");
        assert!(answer["detail"].as_str().unwrap().contains("time was up"));
        assert!(child.called("desktop_act").is_empty());
        until("ended", || computer.snapshot().phase == PhaseView::Idle);
        assert!(!computer.is_live());
    }

    #[test]
    fn the_watcher_ends_an_expired_session_by_itself() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        expire(&computer);
        let live = computer.live().unwrap();
        computer.monitor(&live);
        until("ended", || computer.snapshot().phase == PhaseView::Idle);
        assert!(
            computer
                .snapshot()
                .notice
                .unwrap()
                .text
                .contains("time was up")
        );
    }

    #[test]
    fn the_session_limits_hold() {
        let child = fake_child(normal);
        let computer = started(&child, ControlMode::Control);
        let live = computer.live().unwrap();
        live.actions.store(MAX_ACTIONS, Ordering::SeqCst);
        live.observations.store(MAX_OBSERVATIONS, Ordering::SeqCst);
        assert_eq!(act(&computer, json!({"text": "x"}))["status"], "refused");
        assert!(computer.handle("pc_observe", &json!({})).is_err());
        assert!(child.called("desktop_act").is_empty());
        assert!(child.called("desktop_observe").is_empty());
        end_quietly(&computer);
    }

    #[test]
    fn stop_while_starting_never_goes_live() {
        let child = fake_child(normal);
        let client = child.client.clone();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let computer = Computer::build(
            None,
            true,
            Box::new(move |_| {
                let _ = lock(&wait).recv();
                Ok(client.clone())
            }),
        );
        computer.start(request(ControlMode::Control));
        assert_eq!(computer.snapshot().phase, PhaseView::Starting);
        computer.end(EndReason::User);
        assert_eq!(computer.snapshot().phase, PhaseView::Stopping);
        go.send(()).unwrap();
        until("idle", || computer.snapshot().phase == PhaseView::Idle);
        assert!(!computer.is_live());
        assert_eq!(child.called("session_stop").len(), 1);
    }

    #[test]
    fn wait_change_wakes_on_a_change() {
        let child = fake_child(normal);
        let computer = computer_for(&child);
        let seen = computer.wait_change(u64::MAX, Duration::ZERO);
        assert_eq!(computer.wait_change(seen, Duration::from_millis(10)), seen);
        computer.clear_notice();
        assert_ne!(computer.wait_change(seen, Duration::from_secs(5)), seen);
    }

    #[test]
    fn an_unsupported_pc_never_starts() {
        let computer = Computer::build(None, false, Box::new(|_| panic!("must not launch")));
        assert_eq!(computer.snapshot().install, InstallView::Unsupported);
        computer.start(request(ControlMode::View));
        computer.install();
        assert_eq!(computer.snapshot().phase, PhaseView::Idle);
    }

    #[test]
    fn countdown_and_age_read_naturally() {
        let live = LiveView {
            bot: "main".into(),
            bot_label: "Sera".into(),
            mode: ControlMode::View,
            state: LiveState::Ready,
            remaining_secs: 247,
        };
        assert_eq!(live.countdown(), "4:07");
    }
}
