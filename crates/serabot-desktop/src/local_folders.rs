//! Local folders (0.18, `docs/specs/local-folders.md`): the folders on this PC
//! the user lets the bot see, and the code that enforces that allowlist.
//!
//! The allowlist lives only on this device (`local_folders.json`). The server
//! relays tool calls here and never sees an absolute path. Every request is
//! checked again in this module, whatever the server says: root id lookup,
//! relative-path rules, no `..`, no symlinks / junctions / reparse points on
//! the way, the result must stay inside the canonical root, writes need a
//! read-write root, and credential-like file names are refused.

use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::computer::control::RELAY_ROOT;
use crate::computer::{Computer, EndReason, PollView};
use crate::local_fs::Budget;
use crate::{ApiClient, ApiError};

/// Returns true when a device-local folder notice describes a failure
/// (validation refusal or persistence error) rather than a confirmation.
pub fn notice_is_error(notice: &str) -> bool {
    !notice.starts_with("Added.") && !notice.starts_with("Removed.")
}

/// Write ceiling per request, and read ceiling per call.
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
/// Folders a user can allow.
pub const MAX_FOLDERS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderMode {
    Read,
    ReadWrite,
}

impl FolderMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ReadWrite => "read_write",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "Read only",
            Self::ReadWrite => "Read and write",
        }
    }
}

/// The bots that may use a folder with no grant: the bots that had local folder
/// tools before 0.24. The server uses the same list.
pub const DEFAULT_GRANT_BOTS: [&str; 3] = ["main", "analyst", "maker"];

/// Which of the owner's bots may use a folder. Stored on this device and sent
/// with each registration as `{"mode":"all"}` or `{"mode":"only","bots":[...]}`.
/// The server enforces it on every request. A folder saved before per-bot
/// grants has no `bots` key and gets [`DEFAULT_GRANT_BOTS`], not every bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum BotScope {
    /// Every bot. Chosen by the owner in the picker.
    All,
    Only {
        bots: Vec<String>,
    },
}

impl Default for BotScope {
    /// The grant for a new folder, and for one saved without a grant.
    fn default() -> Self {
        Self::Only {
            bots: DEFAULT_GRANT_BOTS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        }
    }
}

impl BotScope {
    /// Whether `bot` (a bot name, not its title) is in the grant.
    pub fn allows(&self, bot: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only { bots } => bots.iter().any(|name| name == bot),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalFolder {
    /// Short slug the model sees. Never the path.
    pub id: String,
    /// Absolute, canonical path. Stays on this device.
    pub path: String,
    pub mode: FolderMode,
    /// The bots allowed to use this folder ([`DEFAULT_GRANT_BOTS`] when absent).
    #[serde(default)]
    pub bots: BotScope,
}

/// Settings screen: where a folder's lazy size count stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderStatus {
    Counting,
    Done(crate::local_fs::FolderStats),
}

impl FolderStatus {
    /// "Counting\u{2026}" or "1,234 files, 56 folders, 2.3 GiB".
    pub fn label(&self) -> String {
        match self {
            Self::Counting => "Counting\u{2026}".into(),
            Self::Done(stats) => stats.label(),
        }
    }
}

/// What the server receives with each poll: no path.
#[derive(Serialize)]
struct RootView<'a> {
    id: &'a str,
    label: &'a str,
    mode: &'a str,
    bots: &'a BotScope,
}

/// A request relayed by the server.
#[derive(Clone, Debug, Deserialize)]
pub struct LocalRequest {
    pub id: String,
    pub op: String,
    pub root: String,
    pub path: String,
    #[serde(default)]
    pub content: Option<String>,
    /// Operation parameters (ranges, filters, cursors). Clamped here again.
    #[serde(default)]
    pub args: serde_json::Value,
}

const FILE_NAME: &str = "local_folders.json";

pub fn load(dir: &Path) -> Vec<LocalFolder> {
    let Ok(raw) = std::fs::read_to_string(dir.join(FILE_NAME)) else {
        return Vec::new();
    };
    let mut folders: Vec<LocalFolder> = serde_json::from_str(&raw).unwrap_or_default();
    folders.retain(|folder| valid_id(&folder.id));
    folders.truncate(MAX_FOLDERS);
    folders
}

pub fn save(dir: &Path, folders: &[LocalFolder]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let json = serde_json::to_string_pretty(folders).map_err(|error| error.to_string())?;
    std::fs::write(dir.join(FILE_NAME), json).map_err(|error| error.to_string())
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
}

fn slug(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    out = out.trim_matches('-').chars().take(24).collect();
    if out.is_empty() { "folder".into() } else { out }
}

/// Add a folder to the allowlist. `app_dir` (the SeraBot settings directory)
/// and the user's home directory itself can never be allowed.
pub fn add_folder(
    folders: &mut Vec<LocalFolder>,
    path: &Path,
    mode: FolderMode,
    app_dir: Option<&Path>,
) -> Result<String, String> {
    if folders.len() >= MAX_FOLDERS {
        return Err(format!("You can allow at most {MAX_FOLDERS} folders."));
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "That folder could not be opened.".to_string())?;
    if !canonical.is_dir() {
        return Err("Pick a folder, not a file.".into());
    }
    if canonical.parent().is_none() {
        return Err("A whole drive cannot be shared. Pick a folder.".into());
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        && let Ok(home) = Path::new(&home).canonicalize()
        && canonical == home
    {
        return Err("Your whole user folder cannot be shared. Pick a folder inside it.".into());
    }
    if let Some(app_dir) = app_dir
        && let Ok(app_dir) = app_dir.canonicalize()
        && (canonical.starts_with(&app_dir) || app_dir.starts_with(&canonical))
    {
        return Err("That folder holds SeraBot's own settings and cannot be shared.".into());
    }
    let text = canonical.to_string_lossy().into_owned();
    if folders.iter().any(|folder| folder.path == text) {
        return Err("That folder is already on the list.".into());
    }
    let base = slug(
        canonical
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("folder"),
    );
    let mut id = base.clone();
    let mut counter = 2;
    while folders.iter().any(|folder| folder.id == id) {
        id = format!("{}-{counter}", base.chars().take(28).collect::<String>());
        counter += 1;
    }
    folders.push(LocalFolder {
        id: id.clone(),
        path: text,
        mode,
        bots: BotScope::default(),
    });
    Ok(id)
}

// ---------------------------------------------------------------------------
// Enforcement
// ---------------------------------------------------------------------------

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

const BLOCKED_WRITE_EXTENSIONS: [&str; 14] = [
    "exe", "dll", "bat", "cmd", "com", "msi", "scr", "ps1", "vbs", "lnk", "jar", "reg", "hta",
    "sys",
];

/// Credential-like names are never read, written or listed.
pub fn sensitive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || lower.starts_with("id_rsa")
        || lower.starts_with("id_ed25519")
        || lower.starts_with("id_ecdsa")
        || lower.starts_with("credentials")
        || lower == ".netrc"
        || lower == ".git-credentials"
        || [".pem", ".key", ".pfx", ".p12", ".kdbx", ".ppk"]
            .iter()
            .any(|ext| lower.ends_with(ext))
}

fn reserved_device(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    RESERVED.contains(&stem.as_str())
}

/// Symlink, junction or any other reparse point.
pub(crate) fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink() || reparse_point(meta)
}

/// Windows junctions are reparse points that `is_symlink` does not report.
#[cfg(windows)]
fn reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Split and vet the relative path the server sent. `.` alone means the root.
fn components(rel: &str) -> Result<Vec<String>, String> {
    if rel.is_empty() || rel.len() > 512 || rel.contains('\0') || rel.contains(':') {
        return Err("invalid path".into());
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return Err("absolute paths are not allowed".into());
    }
    let mut out = Vec::new();
    for part in rel.split(['/', '\\']) {
        match part {
            "." => continue,
            "" => return Err("empty path component".into()),
            ".." => return Err("'..' is not allowed".into()),
            _ => {}
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err("invalid path component".into());
        }
        if reserved_device(part) {
            return Err("reserved device name".into());
        }
        if part
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err("invalid character in path".into());
        }
        out.push(part.to_owned());
    }
    Ok(out)
}

/// Resolve `rel` under `root` without ever leaving it. Every component that
/// exists is checked to not be a link; the canonical result must start with
/// the canonical root. `must_exist = false` allows a missing final component
/// (a file about to be created).
pub(crate) fn resolve(root: &Path, rel: &str, must_exist: bool) -> Result<PathBuf, String> {
    let root = root
        .canonicalize()
        .map_err(|_| "the allowed folder is no longer available".to_string())?;
    let parts = components(rel)?;
    let mut current = root.clone();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let last = index + 1 == parts.len();
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_link(&meta) {
                    return Err("links and junctions are not followed".into());
                }
                if !last && !meta.is_dir() {
                    return Err("not a folder".into());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if must_exist || !last {
                    return Err("not found".into());
                }
            }
            Err(_) => return Err("could not be opened".into()),
        }
    }
    // Defence in depth: canonicalise what exists and re-check containment.
    let check = if current.exists() {
        current
            .canonicalize()
            .map_err(|error| crate::local_fs::io_reason(&error, "could not be opened"))?
    } else {
        current
            .parent()
            .ok_or_else(|| "invalid path".to_string())?
            .canonicalize()
            .map_err(|error| crate::local_fs::io_reason(&error, "could not be opened"))?
    };
    if !crate::local_fs::path_within(&root, &check) {
        return Err("the path leaves the allowed folder".into());
    }
    Ok(current)
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned()
}

/// Time one relayed request may run before the agent answers without it.
const REQUEST_LIMIT: Duration = Duration::from_secs(22);

/// Run one relayed request against the local allowlist.
pub fn handle(folders: &[LocalFolder], request: &LocalRequest) -> Result<String, String> {
    handle_with(folders, request, &Budget::new(crate::local_fs::WALK_BUDGET))
}

pub fn handle_with(
    folders: &[LocalFolder],
    request: &LocalRequest,
    budget: &Budget,
) -> Result<String, String> {
    let folder = folders
        .iter()
        .find(|folder| folder.id == request.root)
        .ok_or_else(|| "that folder is not on the allowed list".to_string())?;
    let root = Path::new(&folder.path);
    let args = if request.args.is_object() {
        request.args.clone()
    } else {
        serde_json::json!({})
    };
    match request.op.as_str() {
        "list" => crate::local_fs::list(root, &request.path, &args, budget),
        "search" => crate::local_fs::search(root, &request.path, &args, budget),
        "stat" => crate::local_fs::stat(root, &request.path),
        "read" => crate::local_fs::read(root, &request.path, &args, budget),
        "chunk_read" => crate::local_xfer::read_chunk(root, &request.path, &args),
        "put_chunk" => {
            if folder.mode != FolderMode::ReadWrite {
                return Err("that folder is read-only".into());
            }
            crate::local_xfer::put_chunk(
                root,
                &request.path,
                request.content.as_deref().unwrap_or_default(),
                &args,
            )
        }
        "write" => {
            if folder.mode != FolderMode::ReadWrite {
                return Err("that folder is read-only".into());
            }
            write(
                root,
                &request.path,
                request.content.as_deref().unwrap_or_default(),
            )
        }
        _ => Err("unknown operation".into()),
    }
}

/// Run a request on a worker thread so a slow disk or a huge tree can never
/// stall the long-poll loop. Past [`REQUEST_LIMIT`] the walk is cancelled and
/// the agent answers with an error.
fn handle_in_worker(folders: Vec<LocalFolder>, request: LocalRequest) -> Result<String, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let budget = Budget::with_cancel(crate::local_fs::WALK_BUDGET, cancel.clone());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("serabot-local-worker".into())
        .spawn(move || {
            let _ = sender.send(handle_with(&folders, &request, &budget));
        })
        .map_err(|_| "could not start a worker".to_string())?;
    match receiver.recv_timeout(REQUEST_LIMIT) {
        Ok(outcome) => outcome,
        Err(_) => {
            cancel.store(true, Ordering::SeqCst);
            Err("the folder took too long to read; try a smaller path or add filters".into())
        }
    }
}
pub(crate) fn write(root: &Path, rel: &str, content: &str) -> Result<String, String> {
    if content.len() as u64 > MAX_FILE_BYTES {
        return Err("content is larger than 256 KiB".into());
    }
    let path = resolve(root, rel, false)?;
    let name = file_name_of(&path);
    if sensitive_name(&name) {
        return Err("credential-like file names are never written".into());
    }
    let extension = Path::new(&name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if BLOCKED_WRITE_EXTENSIONS.contains(&extension.as_str()) {
        return Err("program and script files are never written".into());
    }
    if path == root.canonicalize().unwrap_or_default() {
        return Err("invalid path".into());
    }
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && (!meta.is_file() || is_link(&meta))
    {
        return Err("the target is not a regular file".into());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "invalid path".to_string())?
        .to_path_buf();
    // Write next to the target, then move into place, so a half-written file
    // never replaces the original.
    let temp = parent.join(format!(".{name}.serabot-tmp"));
    std::fs::write(&temp, content)
        .map_err(|error| crate::local_fs::io_reason(&error, "could not be written"))?;
    if let Err(error) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("could not be written: {}", error.kind()));
    }
    Ok(format!("Wrote {} bytes to {rel}", content.len()))
}

// ---------------------------------------------------------------------------
// Agent: long-polls the server and answers relayed requests.
// ---------------------------------------------------------------------------

/// How long one poll is held open. The server allows 25 s; fewer, longer polls
/// mean fewer requests, token checks and rate-limit hits.
const LOCAL_POLL_WAIT_SECS: u64 = 25;

/// Pause after a 401 or 403 poll: 30 s, 60 s, 120 s, then every 4 minutes,
/// each spread by jitter.
fn denied_delay(denied: u32) -> Duration {
    let secs = 30u64.saturating_mul(1u64 << denied.min(3)).min(300);
    crate::net_policy::jitter(Duration::from_secs(secs))
}

/// Sleep in short steps so a stopped agent does not linger for minutes.
fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let end = std::time::Instant::now() + total;
    while !stop.load(Ordering::SeqCst) {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(500)));
    }
}

/// Poll length while a computer control session is live: a shorter wait keeps
/// the server's view of the session fresh.
const COMPUTER_POLL_WAIT_SECS: u64 = 20;

/// Stops its threads when dropped. The allowlist is shared with them, so
/// removing a folder takes effect on the next request, not the next poll.
///
/// The same poll carries computer control (`crate::computer`): the agent also
/// runs with no folders while a session is live.
pub struct LocalAgent {
    stop: Arc<AtomicBool>,
    folders: Arc<std::sync::RwLock<Vec<LocalFolder>>>,
}

impl Drop for LocalAgent {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// What the agent's threads share.
#[derive(Clone)]
struct AgentLoop {
    client: Arc<ApiClient>,
    stop: Arc<AtomicBool>,
    folders: Arc<std::sync::RwLock<Vec<LocalFolder>>>,
    computer: Computer,
}

impl LocalAgent {
    /// Start polling for these folders using an already-built client. Nothing
    /// runs for an empty list without a computer control session.
    pub fn start(client: ApiClient, folders: Vec<LocalFolder>, computer: Computer) -> Option<Self> {
        Self::spawn(move || Some(client), folders, computer)
    }

    /// Start polling for these folders, constructing the TLS HTTP client on
    /// the background thread so the UI thread never blocks on client setup.
    pub fn start_with_credentials(
        endpoint: url::Url,
        token: secrecy::SecretString,
        folders: Vec<LocalFolder>,
        computer: Computer,
    ) -> Option<Self> {
        Self::spawn(
            move || ApiClient::new(endpoint, token).ok(),
            folders,
            computer,
        )
    }

    fn spawn(
        client: impl FnOnce() -> Option<ApiClient> + Send + 'static,
        folders: Vec<LocalFolder>,
        computer: Computer,
    ) -> Option<Self> {
        if folders.is_empty() && !computer.is_live() {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(std::sync::RwLock::new(folders));
        let (flag, list) = (stop.clone(), shared.clone());
        std::thread::Builder::new()
            .name("serabot-local-folders".into())
            .spawn(move || {
                let Some(client) = client() else {
                    return;
                };
                let agent = AgentLoop {
                    client: Arc::new(client),
                    stop: flag,
                    folders: list,
                    computer,
                };
                let announcer = agent.clone();
                let _ = std::thread::Builder::new()
                    .name("serabot-computer-state".into())
                    .spawn(move || announcer.announce_loop());
                agent.poll_loop();
            })
            .ok()?;
        Some(Self {
            stop,
            folders: shared,
        })
    }

    /// Replace the allowlist the running thread serves.
    pub fn update(&self, folders: Vec<LocalFolder>) {
        if let Ok(mut guard) = self.folders.write() {
            *guard = folders;
        }
    }
}

/// An answer that says the server does not know the `computer` key. Only
/// meaningful for a poll that carried it.
fn rejects_computer(error: &ApiError) -> bool {
    matches!(
        error,
        ApiError::Rejected(_)
            | ApiError::Http(400 | 422)
            | ApiError::Coded {
                status: 400 | 422,
                ..
            }
    )
}

impl AgentLoop {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn allowed(&self) -> Vec<LocalFolder> {
        self.folders
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// One poll with the current allowlist and, while a session is live, its
    /// state.
    fn poll(
        &self,
        view: Option<&PollView>,
        wait_secs: u64,
    ) -> Result<Option<LocalRequest>, ApiError> {
        let reply = self
            .client
            .local_poll(&roots_json(&self.allowed()), view, wait_secs);
        if view.is_some()
            && let Err(error) = &reply
            && rejects_computer(error)
        {
            self.computer.end(EndReason::ServerRefused);
        }
        reply
    }

    fn answer(&self, request: &LocalRequest) {
        let outcome = if request.root == RELAY_ROOT {
            self.computer.handle(&request.op, &request.args)
        } else {
            // Re-read the allowlist: a folder removed while the poll was open
            // must not be served.
            let live = self.allowed();
            if self.stopped() || live.is_empty() {
                Err("local folders are switched off on this PC".to_string())
            } else {
                handle_in_worker(live, request.clone())
            }
        };
        let _ = self.client.local_result(&request.id, outcome);
    }

    /// Answer a request. While a computer control session is live, or when the
    /// request is for one, it runs on its own thread: `pc_stop` must get
    /// through while an action or a slow folder is still busy.
    fn serve(&self, request: LocalRequest) {
        if request.root != RELAY_ROOT && !self.computer.is_live() {
            return self.answer(&request);
        }
        let agent = self.clone();
        let id = request.id.clone();
        let spawned = std::thread::Builder::new()
            .name("serabot-computer-request".into())
            .spawn(move || agent.answer(&request));
        if spawned.is_err() {
            let _ = self
                .client
                .local_result(&id, Err("could not start a worker".into()));
        }
    }

    fn poll_loop(&self) {
        let mut told_live = false;
        let mut backoff = Duration::from_secs(2);
        let mut denied = 0u32;
        while !self.stopped() {
            let view = self.computer.poll_view();
            if view.is_none() && self.allowed().is_empty() {
                // Nothing to offer. The session drops this agent soon.
                sleep_unless_stopped(&self.stop, Duration::from_millis(500));
                continue;
            }
            let wait = if view.is_some() {
                COMPUTER_POLL_WAIT_SECS
            } else {
                LOCAL_POLL_WAIT_SECS
            };
            told_live = view.is_some();
            match self.poll(view.as_ref(), wait) {
                Ok(request) => {
                    backoff = Duration::from_secs(2);
                    denied = 0;
                    if let Some(request) = request {
                        self.serve(request);
                    }
                }
                Err(ApiError::Http(401)) | Err(ApiError::Http(403)) => {
                    // Signed out: back off harder each time and wait
                    // for the session to restart us.
                    sleep_unless_stopped(&self.stop, denied_delay(denied));
                    denied = denied.saturating_add(1);
                }
                Err(_) => {
                    sleep_unless_stopped(&self.stop, crate::net_policy::jitter(backoff));
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                }
            }
        }
        // A poll that still named the session may have crossed the
        // announcer's goodbye, so say it once more.
        if told_live && self.computer.poll_view().is_none() {
            let _ = self.poll(None, 0);
        }
    }

    /// Tell the server at once when a session starts, ends, pauses or waits
    /// for a Confirm, instead of when the long poll next returns. Idle, this
    /// makes no requests.
    fn announce_loop(&self) {
        let mut sent: Option<PollView> = None;
        let mut seen = 0;
        loop {
            // Read before the state, so a change right after it is not missed.
            let stopping = self.stopped();
            let view = self.computer.poll_view();
            let same = match (&sent, &view) {
                (None, None) => true,
                (Some(old), Some(new)) => old.same_state(new),
                _ => false,
            };
            if !same {
                match self.poll(view.as_ref(), 0) {
                    Ok(request) => {
                        sent = view;
                        if let Some(request) = request {
                            self.serve(request);
                        }
                    }
                    Err(_) => sleep_unless_stopped(&self.stop, Duration::from_secs(1)),
                }
            }
            if stopping {
                return;
            }
            seen = self.computer.wait_change(seen, Duration::from_secs(1));
        }
    }
}

/// The allowlist as the server receives it: ids and names, never a path.
fn roots_json(folders: &[LocalFolder]) -> serde_json::Value {
    let roots: Vec<RootView<'_>> = folders
        .iter()
        .map(|folder| RootView {
            id: &folder.id,
            label: Path::new(&folder.path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("folder"),
            mode: folder.mode.as_str(),
            bots: &folder.bots,
        })
        .collect();
    serde_json::to_value(roots).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer::ControlMode;
    use crate::computer::control::tests::live_computer;

    #[test]
    fn poll_backoff_after_a_denial_grows_and_caps() {
        let secs = |n| denied_delay(n).as_secs_f64();
        assert!((24.0..=36.0).contains(&secs(0)));
        assert!((48.0..=72.0).contains(&secs(1)));
        assert!((192.0..=288.0).contains(&secs(3)));
        assert!((192.0..=288.0).contains(&secs(40)));
        assert_eq!(LOCAL_POLL_WAIT_SECS, 25);
    }

    fn fixture() -> (PathBuf, Vec<LocalFolder>) {
        let base = std::env::temp_dir().join(format!("serabot-lf-{}", uuid::Uuid::new_v4()));
        let root = base.join("docs");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), "hello").unwrap();
        std::fs::write(root.join("sub").join("b.md"), "# b").unwrap();
        std::fs::write(root.join(".env"), "SECRET=synthetic").unwrap();
        std::fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
        std::fs::write(base.join("outside.txt"), "outside").unwrap();
        let folders = vec![
            LocalFolder {
                id: "docs".into(),
                path: root.canonicalize().unwrap().to_string_lossy().into_owned(),
                mode: FolderMode::ReadWrite,
                bots: BotScope::All,
            },
            LocalFolder {
                id: "ro".into(),
                path: root.canonicalize().unwrap().to_string_lossy().into_owned(),
                mode: FolderMode::Read,
                bots: BotScope::Only {
                    bots: vec!["main".into()],
                },
            },
        ];
        (base, folders)
    }

    fn request(op: &str, root: &str, path: &str, content: Option<&str>) -> LocalRequest {
        LocalRequest {
            id: "r".into(),
            op: op.into(),
            root: root.into(),
            path: path.into(),
            content: content.map(str::to_owned),
            args: serde_json::Value::Null,
        }
    }

    #[test]
    fn lists_reads_and_writes_inside_the_root() {
        let (base, folders) = fixture();
        let listing = handle(&folders, &request("list", "docs", ".", None)).unwrap();
        assert!(listing.contains("a.txt (5 bytes") && listing.contains("sub/"));
        // Credential-like files are not even listed.
        assert!(!listing.contains(".env"));
        assert_eq!(
            handle(&folders, &request("read", "docs", "sub/b.md", None)).unwrap(),
            "# b"
        );
        handle(
            &folders,
            &request("write", "docs", "new.txt", Some("written")),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(Path::new(&folders[0].path).join("new.txt")).unwrap(),
            "written"
        );
        // Overwrite keeps no temp file around.
        handle(&folders, &request("write", "docs", "new.txt", Some("v2"))).unwrap();
        assert!(
            !Path::new(&folders[0].path)
                .join(".new.txt.serabot-tmp")
                .exists()
        );
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn traversal_absolute_and_odd_paths_are_refused() {
        let (base, folders) = fixture();
        for bad in [
            "../outside.txt",
            "sub/../../outside.txt",
            "..\\outside.txt",
            "/etc/passwd",
            "\\\\server\\share\\x",
            "C:\\Windows\\win.ini",
            "a.txt:stream",
            "sub//b.md",
            "CON",
            "nul.txt",
            "a.txt.",
            "",
        ] {
            assert!(
                handle(&folders, &request("read", "docs", bad, None)).is_err(),
                "{bad:?} should be refused"
            );
        }
        // The file outside the root was never returned.
        assert!(handle(&folders, &request("read", "docs", "../outside.txt", None)).is_err());
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn modes_unknown_roots_and_sensitive_files_are_enforced() {
        let (base, folders) = fixture();
        assert_eq!(
            handle(&folders, &request("write", "ro", "x.txt", Some("x"))).unwrap_err(),
            "that folder is read-only"
        );
        assert!(!Path::new(&folders[0].path).join("x.txt").exists());
        assert!(handle(&folders, &request("read", "nope", "a.txt", None)).is_err());
        assert!(handle(&folders, &request("read", "docs", ".env", None)).is_err());
        assert!(handle(&folders, &request("write", "docs", ".env", Some("x"))).is_err());
        assert!(handle(&folders, &request("write", "docs", "id_rsa", Some("x"))).is_err());
        assert!(handle(&folders, &request("write", "docs", "run.bat", Some("x"))).is_err());
        assert!(
            handle(
                &folders,
                &request("write", "docs", "ghost/new.txt", Some("x"))
            )
            .is_err()
        );
        assert!(handle(&folders, &request("read", "docs", "bin.dat", None)).is_err());
        let big = "a".repeat(MAX_FILE_BYTES as usize + 1);
        assert!(handle(&folders, &request("write", "docs", "big.txt", Some(&big))).is_err());
        assert!(handle(&folders, &request("delete", "docs", "a.txt", None)).is_err());
        std::fs::remove_dir_all(base).ok();
    }

    /// A junction (or symlink) inside the root that points outside it must
    /// not be followed for reads, writes or listings.
    #[cfg(windows)]
    #[test]
    fn junctions_pointing_out_of_the_root_are_not_followed() {
        let (base, folders) = fixture();
        let link = Path::new(&folders[0].path).join("escape");
        let target = base.join("outside_dir");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("secret.txt"), "outside secret").unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output();
        let created = status.map(|out| out.status.success()).unwrap_or(false);
        if !created {
            // Junction creation is unavailable on this host; nothing to test.
            std::fs::remove_dir_all(base).ok();
            return;
        }
        assert!(
            handle(
                &folders,
                &request("read", "docs", "escape/secret.txt", None)
            )
            .is_err()
        );
        assert!(handle(&folders, &request("list", "docs", "escape", None)).is_err());
        assert!(
            handle(
                &folders,
                &request("write", "docs", "escape/new.txt", Some("x"))
            )
            .is_err()
        );
        assert!(!target.join("new.txt").exists());
        // The junction itself is hidden from listings.
        let listing = handle(&folders, &request("list", "docs", ".", None)).unwrap();
        assert!(!listing.contains("escape"));
        let _ = std::process::Command::new("cmd")
            .args(["/C", "rmdir"])
            .arg(&link)
            .output();
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn add_folder_rejects_roots_apps_and_duplicates() {
        let (base, _) = fixture();
        let mut list = Vec::new();
        let docs = base.join("docs");
        let id = add_folder(&mut list, &docs, FolderMode::Read, None).unwrap();
        assert_eq!(id, "docs");
        assert!(add_folder(&mut list, &docs, FolderMode::Read, None).is_err());
        assert!(add_folder(&mut list, &docs.join("a.txt"), FolderMode::Read, None).is_err());
        assert!(add_folder(&mut list, &base.join("missing"), FolderMode::Read, None).is_err());
        // The app settings directory (and anything containing it) is refused.
        assert!(add_folder(&mut list, &base, FolderMode::Read, Some(&docs.join("sub"))).is_err());
        // A drive root is refused.
        let root = base.ancestors().last().unwrap().to_path_buf();
        assert!(add_folder(&mut list, &root, FolderMode::Read, None).is_err());
        // Same folder name gets a distinct id.
        let other = base.join("x").join("docs");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(
            add_folder(&mut list, &other, FolderMode::ReadWrite, None).unwrap(),
            "docs-2"
        );
        // A new folder starts with the default bots; the owner picks All.
        assert_eq!(list[0].bots, BotScope::default());
        assert_eq!(list[1].bots, BotScope::default());
        assert!(list[0].bots.allows("analyst") && !list[0].bots.allows("inbox"));
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn allowlist_round_trips_on_disk() {
        let (base, folders) = fixture();
        save(&base, &folders).unwrap();
        assert_eq!(load(&base), folders);
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn folders_saved_before_bot_grants_load_with_the_default_bots() {
        let base = std::env::temp_dir().join(format!("serabot-lf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join(FILE_NAME),
            r#"[{"id":"docs","path":"C:\\Docs","mode":"read"}]"#,
        )
        .unwrap();
        let loaded = load(&base);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].bots, BotScope::default());
        for bot in DEFAULT_GRANT_BOTS {
            assert!(loaded[0].bots.allows(bot), "{bot}");
        }
        assert!(!loaded[0].bots.allows("inbox"));
        // The wire form the server receives is the explicit list.
        assert_eq!(
            serde_json::to_value(&loaded[0].bots).unwrap(),
            serde_json::json!({"mode": "only", "bots": ["main", "analyst", "maker"]})
        );
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn bot_scope_wire_shape_and_grant_check() {
        let only = BotScope::Only {
            bots: vec!["main".into(), "maker".into()],
        };
        assert_eq!(
            serde_json::to_value(&only).unwrap(),
            serde_json::json!({"mode": "only", "bots": ["main", "maker"]})
        );
        assert_eq!(
            serde_json::to_value(BotScope::All).unwrap(),
            serde_json::json!({"mode": "all"})
        );
        let back: BotScope =
            serde_json::from_value(serde_json::json!({"mode": "only", "bots": ["analyst"]}))
                .unwrap();
        assert!(back.allows("analyst") && !back.allows("main"));
        let none = BotScope::Only { bots: Vec::new() };
        assert!(!none.allows("main"));
        assert!(BotScope::All.allows("anyone"));
    }

    #[test]
    fn components_helper_flags_dot_and_traversal() {
        assert_eq!(components("./a/b").unwrap(), vec!["a", "b"]);
        assert!(components("a/./../b").is_err());
    }

    #[test]
    fn notice_classification_distinguishes_success_from_errors() {
        assert!(!notice_is_error("Added. The bot can read this folder."));
        assert!(!notice_is_error(
            "Removed. The bot can no longer see that folder."
        ));
        assert!(notice_is_error("Could not save the folder list: denied"));
        assert!(notice_is_error("Only real folders can be allowed."));
    }

    /// A tiny HTTP server: records each poll body and hands out `requests`
    /// one per poll, then `answers` collects what came back.
    struct FakeServer {
        endpoint: url::Url,
        polls: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        answers: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>,
        requests: Arc<std::sync::Mutex<std::collections::VecDeque<serde_json::Value>>>,
    }

    fn fake_server(status: u16) -> FakeServer {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint =
            url::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = FakeServer {
            endpoint,
            polls: Arc::default(),
            answers: Arc::default(),
            requests: Arc::default(),
        };
        let (polls, answers, requests) = (
            server.polls.clone(),
            server.answers.clone(),
            server.requests.clone(),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (polls, answers, requests) = (polls.clone(), answers.clone(), requests.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut first = String::new();
                    reader.read_line(&mut first).unwrap();
                    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                    let mut length = 0;
                    loop {
                        let mut header = String::new();
                        if reader.read_line(&mut header).unwrap() <= 2 {
                            break;
                        }
                        if let Some(value) =
                            header.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0u8; length];
                    reader.read_exact(&mut body).unwrap();
                    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let reply = if path == "/v1/local/poll" {
                        let wait = body["wait_secs"].as_u64().unwrap();
                        polls.lock().unwrap().push(body);
                        let next = requests.lock().unwrap().pop_front();
                        if next.is_none() && wait > 0 {
                            std::thread::sleep(Duration::from_millis(30));
                        }
                        serde_json::json!({"request": next})
                    } else {
                        let id = path.rsplit('/').next().unwrap().to_owned();
                        answers.lock().unwrap().push((id, body));
                        serde_json::json!({"accepted": true})
                    }
                    .to_string();
                    let _ = write!(
                        reader.get_mut(),
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                });
            }
        });
        server
    }

    fn agent_for(
        server: &FakeServer,
        folders: Vec<LocalFolder>,
        computer: &Computer,
    ) -> Option<LocalAgent> {
        LocalAgent::start_with_credentials(
            server.endpoint.clone(),
            secrecy::SecretString::new("t".repeat(40)),
            folders,
            computer.clone(),
        )
    }

    fn until(what: &str, check: impl Fn() -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !check() {
            assert!(
                std::time::Instant::now() < end,
                "timed out waiting for: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn an_idle_poll_has_no_computer_key() {
        let (base, folders) = fixture();
        let server = fake_server(200);
        let agent = agent_for(&server, folders, &Computer::new()).unwrap();
        until("polls", || server.polls.lock().unwrap().len() >= 3);
        drop(agent);
        for poll in server.polls.lock().unwrap().iter() {
            let keys: Vec<&String> = poll.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["roots", "wait_secs"]);
            assert_eq!(poll["roots"][0]["id"], "docs");
            assert!(!poll.to_string().contains("serabot-lf-"), "no path is sent");
        }
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn nothing_polls_without_folders_or_a_session() {
        let server = fake_server(200);
        assert!(agent_for(&server, Vec::new(), &Computer::new()).is_none());
    }

    #[test]
    fn a_live_session_polls_without_folders_and_says_when_it_ends() {
        let (computer, _child) = live_computer(ControlMode::View);
        let server = fake_server(200);
        server
            .requests
            .lock()
            .unwrap()
            .push_back(serde_json::json!({
                "id": "req-1", "op": "pc_observe", "root": "computer", "path": ".",
                "args": {"max_edge": 1280}
            }));
        let agent = agent_for(&server, Vec::new(), &computer).unwrap();
        until("the answer", || !server.answers.lock().unwrap().is_empty());
        let (id, answer) = server.answers.lock().unwrap()[0].clone();
        assert_eq!((id.as_str(), &answer["ok"]), ("req-1", &true.into()));
        assert!(answer["text"].as_str().unwrap().contains("jpeg_base64"));
        {
            let polls = server.polls.lock().unwrap();
            let sent = &polls[0]["computer"];
            assert_eq!(
                (&sent["bot"], &sent["mode"]),
                (&"main".into(), &"view".into())
            );
            assert_eq!(sent["state"], "ready");
            assert!(sent["expires_in_secs"].as_u64().unwrap() <= 300);
        }
        computer.end(EndReason::User);
        drop(agent);
        // The last word to the server is a poll without the key.
        until("the goodbye", || {
            server
                .polls
                .lock()
                .unwrap()
                .iter()
                .any(|poll| poll.get("computer").is_none())
        });
        computer.end_and_wait(EndReason::User);
    }

    #[test]
    fn a_stop_from_the_server_ends_the_session() {
        let (computer, _child) = live_computer(ControlMode::Control);
        let server = fake_server(200);
        server
            .requests
            .lock()
            .unwrap()
            .push_back(serde_json::json!({
                "id": "req-1", "op": "pc_stop", "root": "computer", "path": "."
            }));
        let _agent = agent_for(&server, Vec::new(), &computer).unwrap();
        until("the stop", || !computer.is_live());
        until("the answer", || !server.answers.lock().unwrap().is_empty());
        assert_eq!(
            server.answers.lock().unwrap()[0].1["text"],
            r#"{"status":"stopped"}"#
        );
        computer.end_and_wait(EndReason::User);
    }

    #[test]
    fn a_server_that_rejects_the_key_ends_the_session_with_a_reason() {
        let (computer, _child) = live_computer(ControlMode::View);
        let server = fake_server(422);
        let _agent = agent_for(&server, Vec::new(), &computer).unwrap();
        until("the end", || !computer.is_live());
        let notice = computer.snapshot().notice.unwrap();
        assert!(notice.error && notice.text.contains("Update the server"));
        computer.end_and_wait(EndReason::User);
    }
}
