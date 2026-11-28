//! SeraBot-managed Python environment for the Claude Agent SDK gateway.
//!
//! The gateway script and its pinned requirements are compiled into the
//! binary. They are written to a managed directory, and a venv there is filled
//! by a background `pip install`. A marker holding the requirements hash is
//! written only after a complete, importable install, so a failed or
//! interrupted one is rebuilt from scratch. pip runs with a cleared
//! environment: no server or gateway secret reaches it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::error::{Result, SeraError};

const SERVER_PY: &str = include_str!("../../../../services/claude_gateway/server.py");
const REQUIREMENTS: &str = include_str!("../../../../services/claude_gateway/requirements.txt");

pub const CODE_INSTALLING: &str = "gateway_installing";
pub const CODE_INSTALL_FAILED: &str = "gateway_install_failed";

/// Budget for the whole install (venv, pip and the import check).
const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a failure is reported before the next call tries again.
const RETRY_COOLDOWN: Duration = Duration::from_secs(60);
const MIN_PYTHON: (u32, u32) = (3, 12);
const OUTPUT_TAIL_BYTES: usize = 1500;
const MARKER_FILE: &str = ".serabot-requirements.sha256";
const PROBE_SCRIPT: &str =
    "import sys; print('%d.%d' % sys.version_info[:2]); print(sys.executable)";
const IMPORT_SCRIPT: &str = "import uvicorn, starlette, claude_agent_sdk";

/// Everything else, including every token, is withheld from the installer.
const INSTALL_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "PIP_CERT",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// Where the install of the managed environment stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallState {
    Ready,
    Installing,
    Failed(String),
}

impl InstallState {
    pub fn word(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Installing => "installing",
            Self::Failed(_) => "failed",
        }
    }

    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Ready => None,
            Self::Installing => Some(INSTALLING_MESSAGE),
            Self::Failed(message) => Some(message),
        }
    }
}

const INSTALLING_MESSAGE: &str = "SeraBot is installing the Claude Agent SDK gateway's Python packages. This can take a few minutes; try again shortly.";

/// Whether the script at `path` is this version's, whatever its line endings.
pub(super) fn is_current_script(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .is_ok_and(|text| text.replace("\r\n", "\n") == SERVER_PY.replace("\r\n", "\n"))
}

struct RunOutput {
    success: bool,
    /// Combined stdout and stderr, bounded to its tail.
    output: String,
}

/// Runs one installer command. Tests replace it so nothing touches the network.
trait Runner: Send + Sync {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        timeout: Duration,
    ) -> std::io::Result<RunOutput>;
}

struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        timeout: Duration,
    ) -> std::io::Result<RunOutput> {
        // A file rather than a pipe: a chatty pip can never block on it.
        let log = cwd.join("install.log");
        let file = std::fs::File::create(&log)?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file);
        for name in INSTALL_ENV_ALLOWLIST {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        let mut child = cmd.spawn()?;
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let bytes = std::fs::read(&log).unwrap_or_default();
        let tail = &bytes[bytes.len().saturating_sub(OUTPUT_TAIL_BYTES)..];
        Ok(RunOutput {
            success: status.success(),
            output: String::from_utf8_lossy(tail).trim().to_owned(),
        })
    }
}

#[derive(Default)]
enum Progress {
    #[default]
    Idle,
    Installing,
    Failed {
        message: String,
        at: Instant,
    },
}

/// Single-flight installer for the managed directory.
pub(super) struct ManagedInstall {
    dir: PathBuf,
    progress: Arc<Mutex<Progress>>,
    runner: Arc<dyn Runner>,
}

impl ManagedInstall {
    pub(super) fn new(dir: PathBuf) -> Self {
        // Commands run with another working directory, so the path must not
        // depend on the current one.
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        Self {
            dir,
            progress: Arc::default(),
            runner: Arc::new(ProcessRunner),
        }
    }

    /// Write the embedded `server.py` into the managed directory.
    pub(super) fn write_script(&self) -> Result<PathBuf> {
        let path = self.dir.join("server.py");
        write_if_changed(&path, SERVER_PY).map_err(|err| SeraError::Rejected {
            code: "gateway_script_missing",
            message: format!(
                "Could not write the Claude Agent SDK gateway to {}: {err}",
                path.display()
            ),
        })?;
        Ok(path)
    }

    /// The venv's Python once it is installed. Otherwise starts the background
    /// install (unless one runs or just failed) and returns at once.
    pub(super) fn python(&self) -> Result<PathBuf> {
        let mut progress = lock(&self.progress);
        match &*progress {
            Progress::Installing => return Err(installing_error()),
            Progress::Failed { message, at } if at.elapsed() < RETRY_COOLDOWN => {
                return Err(SeraError::Rejected {
                    code: CODE_INSTALL_FAILED,
                    message: message.clone(),
                });
            }
            _ => {}
        }
        // Checked under the lock, so a finishing install is never restarted.
        if is_installed(&self.dir) {
            return Ok(venv_python(&self.dir));
        }
        let (dir, shared, runner) = (self.dir.clone(), self.progress.clone(), self.runner.clone());
        *progress = Progress::Installing;
        let spawned = std::thread::Builder::new()
            .name("claude-gateway-install".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    install(&dir, runner.as_ref(), INSTALL_TIMEOUT)
                }))
                .unwrap_or_else(|_| Err("The installer stopped unexpectedly.".into()));
                *lock(&shared) = match result {
                    Ok(()) => {
                        tracing::info!("installed the Claude Agent SDK gateway packages");
                        Progress::Idle
                    }
                    Err(reason) => {
                        let message =
                            format!("Installing the Claude Agent SDK gateway failed. {reason}");
                        tracing::warn!(%message, "Claude Agent SDK gateway install failed");
                        Progress::Failed {
                            message,
                            at: Instant::now(),
                        }
                    }
                };
            });
        if let Err(err) = spawned {
            *progress = Progress::Idle;
            return Err(SeraError::Rejected {
                code: CODE_INSTALL_FAILED,
                message: format!("Could not start the gateway installer: {err}"),
            });
        }
        Err(installing_error())
    }

    /// Forget a failure so the next call installs again without waiting.
    pub(super) fn retry_now(&self) {
        let mut progress = lock(&self.progress);
        if matches!(*progress, Progress::Failed { .. }) {
            *progress = Progress::Idle;
        }
    }

    /// Drop the marker so a broken environment is rebuilt on the next call.
    pub(super) fn invalidate(&self) {
        let _ = std::fs::remove_file(marker_path(&self.dir));
    }

    /// `None` when nothing is installed and no install was attempted.
    pub(super) fn state(&self) -> Option<InstallState> {
        match &*lock(&self.progress) {
            Progress::Installing => Some(InstallState::Installing),
            Progress::Failed { message, .. } => Some(InstallState::Failed(message.clone())),
            Progress::Idle => is_installed(&self.dir).then_some(InstallState::Ready),
        }
    }
}

fn lock(progress: &Mutex<Progress>) -> std::sync::MutexGuard<'_, Progress> {
    progress
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn installing_error() -> SeraError {
    SeraError::Rejected {
        code: CODE_INSTALLING,
        message: INSTALLING_MESSAGE.into(),
    }
}

fn venv_python(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("venv/Scripts/python.exe")
    } else {
        dir.join("venv/bin/python")
    }
}

fn marker_path(dir: &Path) -> PathBuf {
    dir.join("venv").join(MARKER_FILE)
}

fn requirements_hash() -> String {
    hex::encode(Sha256::digest(REQUIREMENTS.as_bytes()))
}

fn is_installed(dir: &Path) -> bool {
    venv_python(dir).is_file()
        && std::fs::read_to_string(marker_path(dir))
            .is_ok_and(|marker| marker.trim() == requirements_hash())
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|existing| existing == content) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

/// Build the venv from scratch. The marker is written last.
fn install(dir: &Path, runner: &dyn Runner, timeout: Duration) -> std::result::Result<(), String> {
    let deadline = Instant::now() + timeout;
    write_if_changed(&dir.join("requirements.txt"), REQUIREMENTS)
        .map_err(|err| format!("Could not write to {}: {err}", dir.display()))?;

    let system = find_python(dir, runner, deadline)?;
    let step = |program: &Path, args: &[&str], what: &str| {
        let left = deadline.saturating_duration_since(Instant::now());
        match runner.run(program, args, dir, left) {
            Ok(out) if out.success => Ok(()),
            Ok(out) => Err(format!("{what} failed: {}", redact_url_logins(&out.output))),
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => Err(format!(
                "{what} did not finish within the {}-second install limit.",
                timeout.as_secs()
            )),
            Err(err) => Err(format!("{what} could not be run: {err}")),
        }
    };

    step(&system, &["-c", "import venv, ensurepip"], "The venv check").map_err(|detail| {
        format!(
            "Python's venv module is missing. On Debian or Ubuntu run `sudo apt install python3-venv`. {detail}"
        )
    })?;

    let venv = dir.join("venv");
    if venv.exists() {
        // The marker goes first: a half-removed venv must not look installed.
        let _ = std::fs::remove_file(marker_path(dir));
        std::fs::remove_dir_all(&venv)
            .map_err(|err| format!("Could not remove the old {}: {err}", venv.display()))?;
    }
    step(
        &system,
        &["-m", "venv", "venv"],
        "Creating the virtual environment",
    )?;
    let python = venv_python(dir);
    step(
        &python,
        &[
            "-m",
            "pip",
            "install",
            "--disable-pip-version-check",
            "--no-input",
            "--no-cache-dir",
            "-r",
            "requirements.txt",
        ],
        "pip install",
    )?;
    step(&python, &["-c", IMPORT_SCRIPT], "The package import check")?;
    write_if_changed(&marker_path(dir), &requirements_hash())
        .map_err(|err| format!("Could not record the install: {err}"))
}

/// The first Python on this host that is new enough.
fn find_python(
    dir: &Path,
    runner: &dyn Runner,
    deadline: Instant,
) -> std::result::Result<PathBuf, String> {
    let mut candidates: Vec<(&str, Vec<&str>)> = [
        "python3",
        "python",
        "python3.14",
        "python3.13",
        "python3.12",
    ]
    .into_iter()
    .map(|name| (name, vec!["-c", PROBE_SCRIPT]))
    .collect();
    if cfg!(windows) {
        candidates.push(("py", vec!["-3", "-c", PROBE_SCRIPT]));
    }
    let mut too_old = None;
    for (program, args) in candidates {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(out) = runner.run(Path::new(program), &args, dir, left) else {
            continue;
        };
        if !out.success {
            continue;
        }
        let mut lines = out.output.lines().map(str::trim);
        let version = lines.next().and_then(|line| {
            let (major, minor) = line.split_once('.')?;
            Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
        });
        match (version, lines.next()) {
            (Some(found), Some(path)) if found >= MIN_PYTHON && !path.is_empty() => {
                return Ok(PathBuf::from(path));
            }
            (Some(found), _) => too_old = Some(found),
            _ => {}
        }
    }
    let found = too_old
        .map(|(major, minor)| format!(" (found only {major}.{minor})"))
        .unwrap_or_default();
    Err(format!(
        "Python {}.{} or newer was not found{found}. Install it (Debian or Ubuntu: `sudo apt install python3 python3-venv`) or set [claude_gateway] python_bin.",
        MIN_PYTHON.0, MIN_PYTHON.1
    ))
}

/// pip echoes index and proxy URLs, which can carry a login.
fn redact_url_logins(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let (head, tail) = rest.split_at(start + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("[REDACTED]");
                rest = &tail[at..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pretend toolchain: no process is started and nothing is downloaded.
    #[derive(Default)]
    struct FakeRunner {
        version: &'static str,
        /// The first argument pair that fails, e.g. `-m pip`.
        failing: Mutex<Option<&'static str>>,
        timing_out: Option<&'static str>,
        calls: Mutex<Vec<String>>,
        /// Held by a test to keep the install in flight.
        gate: Arc<Mutex<()>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            Self {
                version: "3.12",
                ..Default::default()
            }
        }

        fn count(&self, needle: &str) -> usize {
            let calls = self.calls.lock().unwrap();
            calls.iter().filter(|c| c.contains(needle)).count()
        }
    }

    impl Runner for FakeRunner {
        fn run(
            &self,
            _program: &Path,
            args: &[&str],
            cwd: &Path,
            _timeout: Duration,
        ) -> std::io::Result<RunOutput> {
            let _held = self.gate.lock().unwrap();
            let line = args.join(" ");
            self.calls.lock().unwrap().push(line.clone());
            if self.timing_out.is_some_and(|n| line.contains(n)) {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            if self
                .failing
                .lock()
                .unwrap()
                .is_some_and(|n| line.contains(n))
            {
                return Ok(RunOutput {
                    success: false,
                    output: "error at https://bob:hunter2@index.invalid/simple".into(),
                });
            }
            if line == "-m venv venv" {
                let python = venv_python(cwd);
                std::fs::create_dir_all(python.parent().unwrap())?;
                std::fs::write(python, "")?;
            }
            Ok(RunOutput {
                success: true,
                output: format!("{}\n/fake/python", self.version),
            })
        }
    }

    fn managed(dir: &Path, runner: Arc<FakeRunner>) -> ManagedInstall {
        ManagedInstall {
            runner,
            ..ManagedInstall::new(dir.to_path_buf())
        }
    }

    fn settle(install: &ManagedInstall) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while install.state() == Some(InstallState::Installing) {
            assert!(Instant::now() < deadline, "install never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn code(result: Result<PathBuf>) -> &'static str {
        match result {
            Err(SeraError::Rejected { code, .. }) => code,
            other => panic!("expected a rejection, got {other:?}"),
        }
    }

    #[test]
    fn install_is_single_flight_then_ready_and_not_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeRunner::new());
        let install = managed(dir.path(), runner.clone());
        assert_eq!(install.state(), None);

        let gate = runner.gate.clone();
        let held = gate.lock().unwrap();
        assert_eq!(code(install.python()), CODE_INSTALLING);
        assert_eq!(code(install.python()), CODE_INSTALLING);
        assert_eq!(install.state(), Some(InstallState::Installing));
        drop(held);
        settle(&install);

        assert_eq!(install.state(), Some(InstallState::Ready));
        assert_eq!(install.python().unwrap(), venv_python(&install.dir));
        assert_eq!(runner.count("-m pip install"), 1);
    }

    #[test]
    fn a_failed_install_leaves_no_marker_and_retries_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeRunner::new());
        *runner.failing.lock().unwrap() = Some("-m pip");
        let install = managed(dir.path(), runner.clone());

        assert_eq!(code(install.python()), CODE_INSTALLING);
        settle(&install);
        assert!(!marker_path(&install.dir).exists());
        let Some(InstallState::Failed(message)) = install.state() else {
            panic!("expected a failure");
        };
        assert!(message.contains("pip install failed"), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
        assert_eq!(code(install.python()), CODE_INSTALL_FAILED);
        assert_eq!(runner.count("-m pip install"), 1);

        let leftover = install.dir.join("venv/half-written");
        std::fs::write(&leftover, "x").unwrap();
        *runner.failing.lock().unwrap() = None;
        install.retry_now();
        assert_eq!(code(install.python()), CODE_INSTALLING);
        settle(&install);
        assert_eq!(install.state(), Some(InstallState::Ready));
        assert!(!leftover.exists());
    }

    #[test]
    fn changed_requirements_or_an_invalidated_marker_reinstall() {
        let dir = tempfile::tempdir().unwrap();
        let runner = FakeRunner::new();
        install(dir.path(), &runner, INSTALL_TIMEOUT).unwrap();
        assert!(is_installed(dir.path()));

        std::fs::write(marker_path(dir.path()), "hash-of-older-requirements").unwrap();
        assert!(!is_installed(dir.path()));
        install(dir.path(), &runner, INSTALL_TIMEOUT).unwrap();
        assert!(is_installed(dir.path()));

        ManagedInstall::new(dir.path().to_path_buf()).invalidate();
        assert!(!is_installed(dir.path()));
    }

    #[test]
    fn missing_python_old_python_missing_venv_and_timeout_are_explained() {
        let dir = tempfile::tempdir().unwrap();
        let run = |runner: FakeRunner| {
            let err = install(dir.path(), &runner, INSTALL_TIMEOUT).unwrap_err();
            assert!(!marker_path(dir.path()).exists());
            err
        };

        let absent = FakeRunner::new();
        *absent.failing.lock().unwrap() = Some("sys.version_info");
        assert!(run(absent).contains("Python 3.12 or newer was not found."));

        let old = FakeRunner {
            version: "3.11",
            ..FakeRunner::new()
        };
        assert!(run(old).contains("found only 3.11"));

        let no_venv = FakeRunner::new();
        *no_venv.failing.lock().unwrap() = Some("ensurepip");
        assert!(run(no_venv).contains("python3-venv"));

        let slow = FakeRunner {
            timing_out: Some("-m pip"),
            ..FakeRunner::new()
        };
        assert!(run(slow).contains("300-second install limit"));
    }

    #[test]
    fn embedded_script_is_written_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let install = ManagedInstall::new(dir.path().join("runtime"));
        let script = install.write_script().unwrap();
        std::fs::write(&script, "tampered").unwrap();
        install.write_script().unwrap();
        assert_eq!(std::fs::read_to_string(script).unwrap(), SERVER_PY);
    }

    #[test]
    fn the_installer_environment_holds_no_secret_names() {
        for name in INSTALL_ENV_ALLOWLIST {
            let upper = name.to_ascii_uppercase();
            for word in ["TOKEN", "KEY", "SECRET", "ANTHROPIC", "CLAUDE", "SERABOT"] {
                assert!(!upper.contains(word), "{name}");
            }
        }
    }

    #[test]
    fn url_logins_are_redacted() {
        assert_eq!(
            redact_url_logins("a http://u:p@host/x b https://host/y@z"),
            "a http://[REDACTED]@host/x b https://host/y@z"
        );
    }
}
