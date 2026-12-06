//! Managed Python workspace for Office, PDF, chart, data, and custom tools (`0.75.0`).
//!
//! Provides a SeraBot-managed Python virtual environment in
//! `<base_dir>/data/python_workspace/venv` pre-populated with pinned wheels for
//! ReportLab, pypdf, pdfplumber, pypdfium2, fpdf2, python-docx, mammoth,
//! markdown, beautifulsoup4, lxml, jinja2, openpyxl, xlsxwriter, pandas,
//! numpy, tabulate, python-pptx, matplotlib, and qrcode.
//!
//! Security invariants:
//! - Scripts run under `python -I` (isolated mode) with `env_clear()` +
//!   `RUN_ENV_ALLOWLIST` (zero server or member secrets in child env).
//! - Each execution lives inside an ephemeral `tempfile::tempdir()` (`in/`,
//!   `out/`, `tmp/`). Inputs come only from UID-checked `ArtifactStore` hashes
//!   or `user_inbox::resolve` paths.
//! - `services/python_workspace/runner.py` installs `sys.addaudithook` to
//!   forbid child processes unconditionally, forbid outbound sockets when
//!   `[python] block_network = true`, and contain all filesystem writes/edits
//!   inside `work_dir`.
//! - Dynamic packages (`python_packages` / `python_run(packages=...)`) validate
//!   strict PEP 508 specs (no URLs, paths, or flags) and enforce
//!   `--only-binary=:all:` by default so untrusted `setup.py` never executes.
//! - Every produced output file is scanned (filename + text policy, PDF active
//!   content inspection, and OOXML macro check) before saving to `ArtifactStore`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{Config, PythonConfig};
use crate::domain::Language;
use crate::error::{Result, SeraError};
use crate::gateway::{Tool, ToolContext, ToolOutput, ToolSpec};
use crate::library::LibraryMirror;
use crate::maker::{ArtifactMeta, ArtifactStore, list_saved_artifact};
use crate::pdf_ops;
use crate::policy::Policy;
use crate::store::Store;

pub const RUNNER_PY: &str = include_str!("../../../services/python_workspace/runner.py");
pub const RENDER_PDF_PAGES_PY: &str =
    include_str!("../../../services/python_workspace/render_pdf_pages.py");
pub const REQUIREMENTS_TXT: &str =
    include_str!("../../../services/python_workspace/requirements.txt");

pub const PYTHON_RUN_TOOL: &str = "python_run";
pub const PYTHON_PACKAGES_TOOL: &str = "python_packages";

pub const CODE_PYTHON_DISABLED: &str = "python_disabled";
pub const CODE_DYNAMIC_DISABLED: &str = "python_dynamic_packages_disabled";
pub const CODE_INSTALL_FAILED: &str = "python_workspace_install_failed";

const INSTALL_TIMEOUT: Duration = Duration::from_secs(360);
const RETRY_COOLDOWN: Duration = Duration::from_secs(60);
const MIN_PYTHON: (u32, u32) = (3, 10);
const OUTPUT_TAIL_BYTES: usize = 2000;
const MARKER_FILE: &str = ".serabot-requirements.sha256";
const EXTRA_PACKAGES_FILE: &str = "extra_packages.txt";
const PROBE_SCRIPT: &str =
    "import sys; print('%d.%d' % sys.version_info[:2]); print(sys.executable)";
const IMPORT_SCRIPT: &str = "import reportlab, PIL, pypdf, pdfplumber, pypdfium2, docx, openpyxl, xlsxwriter, pptx, pandas, matplotlib, qrcode";

const MAX_SCRIPT_CHARS: usize = 100_000;
const MAX_PACKAGES_PER_CALL: usize = 10;
const MAX_INPUT_ITEMS: usize = 25;
const MAX_INPUT_BYTES_TOTAL: usize = 100 * 1024 * 1024;
const MAX_PIPE_CAPTURE_BYTES: usize = 512 * 1024;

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

const RUN_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "LANG",
    "LC_ALL",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub success: bool,
    pub output: String,
}

/// Runs one installer/pip command. Tests replace it so nothing touches the network.
pub trait Runner: Send + Sync {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        timeout: Duration,
    ) -> std::io::Result<RunOutput>;
}

pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        timeout: Duration,
    ) -> std::io::Result<RunOutput> {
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

#[derive(Debug, Clone)]
pub struct ScriptExecOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

fn read_capped_pipe<R: std::io::Read>(mut reader: R, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = (cap - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    if truncated {
        out.extend_from_slice(b"\n...[output truncated]");
    }
    out
}

/// Execute an isolated Python subprocess with bounded pipe capture and hard timeout.
pub fn run_isolated_python(
    python: &Path,
    args: &[&str],
    cwd: &Path,
    extra_envs: &[(&str, &str)],
    timeout_secs: u64,
    max_stdout_chars: usize,
) -> Result<ScriptExecOutput> {
    let mut cmd = Command::new(python);
    cmd.arg("-I");
    for arg in args {
        cmd.arg(arg);
    }
    cmd.current_dir(cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in RUN_ENV_ALLOWLIST {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    for (k, v) in extra_envs {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| SeraError::Internal(format!("failed to start Python process: {e}")))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let cap = max_stdout_chars
        .saturating_mul(4)
        .clamp(64 * 1024, MAX_PIPE_CAPTURE_BYTES);

    let out_handle = std::thread::spawn(move || {
        stdout_pipe
            .map(|r| read_capped_pipe(r, cap))
            .unwrap_or_default()
    });
    let err_handle = std::thread::spawn(move || {
        stderr_pipe
            .map(|r| read_capped_pipe(r, cap))
            .unwrap_or_default()
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(SeraError::Internal(format!(
                "Python execution timed out after {timeout_secs}s"
            )));
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let stdout_raw = out_handle.join().unwrap_or_default();
    let stderr_raw = err_handle.join().unwrap_or_default();

    let stdout = truncate_chars(&String::from_utf8_lossy(&stdout_raw), max_stdout_chars);
    let stderr = truncate_chars(&String::from_utf8_lossy(&stderr_raw), max_stdout_chars);

    Ok(ScriptExecOutput {
        success: status.success(),
        exit_code: status.code(),
        stdout,
        stderr,
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    for (count, (idx, _)) in text.char_indices().enumerate() {
        if count == max_chars {
            let mut out = text[..idx].to_owned();
            out.push_str("\n...[truncated]");
            return out;
        }
    }
    text.to_owned()
}

#[derive(Default)]
enum InstallProgress {
    #[default]
    Idle,
    Installing,
    Failed {
        message: String,
        at: Instant,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct PythonWorkspaceStatus {
    pub enabled: bool,
    pub ready: bool,
    pub installing: bool,
    pub error: Option<String>,
    pub python_version: Option<String>,
    pub allow_dynamic_packages: bool,
    pub wheel_only: bool,
    pub block_network: bool,
    pub default_packages: Vec<String>,
    pub extra_packages: Vec<String>,
}

/// Validated PEP 508 package spec (`name` + optional version specifier).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPackage {
    pub spec: String,
    pub canonical_name: String,
}

pub fn canonical_package_name(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c == '_' || c == '.' { '-' } else { c })
        .collect()
}

pub fn validate_package_spec(raw: &str) -> Result<ValidatedPackage> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(SeraError::Validation(
            "package specification must be 1 to 128 characters".into(),
        ));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(SeraError::Validation(format!(
            "invalid package specification '{trimmed}': whitespace or control characters are not allowed"
        )));
    }
    if trimmed.starts_with('-')
        || trimmed.contains(['/', '\\', ':', '@', ';', '&', '|', '$', '`', '"', '\''])
    {
        return Err(SeraError::Validation(format!(
            "invalid package specification '{trimmed}': only PyPI package names and version constraints are allowed"
        )));
    }

    // Strip extras like pkg[extra] -> disallowed for simplicity & predictable auditing,
    // or split at the first version operator.
    let op_idx = trimmed.find(['=', '<', '>', '!', '~']);
    let (name_part, ver_part) = match op_idx {
        Some(idx) => (&trimmed[..idx], Some(&trimmed[idx..])),
        None => (trimmed, None),
    };
    if name_part.is_empty() || name_part.len() > 64 {
        return Err(SeraError::Validation(format!(
            "invalid package name '{name_part}'"
        )));
    }
    let mut chars = name_part.chars();
    let Some(first) = chars.next() else {
        return Err(SeraError::Validation("package name is empty".into()));
    };
    if !first.is_ascii_alphanumeric()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(SeraError::Validation(format!(
            "invalid package name '{name_part}'"
        )));
    }
    if let Some(ver) = ver_part
        && (ver.is_empty()
            || !ver.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(
                        c,
                        '.' | '_' | ',' | '<' | '>' | '=' | '!' | '~' | '+' | '-' | '*'
                    )
            }))
    {
        return Err(SeraError::Validation(format!(
            "invalid version constraint in '{trimmed}'"
        )));
    }
    Ok(ValidatedPackage {
        spec: trimmed.to_owned(),
        canonical_name: canonical_package_name(name_part),
    })
}

pub fn default_packages() -> Vec<String> {
    REQUIREMENTS_TXT
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn default_canonical_names() -> HashSet<String> {
    default_packages()
        .into_iter()
        .filter_map(|line| validate_package_spec(&line).ok().map(|v| v.canonical_name))
        .collect()
}

/// Single-flight managed Python workspace under `<base_dir>/data/python_workspace/venv`.
pub struct ManagedPythonWorkspace {
    dir: PathBuf,
    config: PythonConfig,
    progress: Arc<Mutex<InstallProgress>>,
    notify: Arc<tokio::sync::Notify>,
    pip_lock: Arc<tokio::sync::Mutex<()>>,
    runner: Arc<dyn Runner>,
}

impl ManagedPythonWorkspace {
    pub fn new(config: &Config) -> Self {
        let dir = config.path("data/python_workspace");
        Self {
            dir: std::path::absolute(&dir).unwrap_or(dir),
            config: config.python.clone(),
            progress: Arc::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            pip_lock: Arc::new(tokio::sync::Mutex::new(())),
            runner: Arc::new(ProcessRunner),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_runner(dir: PathBuf, config: PythonConfig, runner: Arc<dyn Runner>) -> Self {
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        Self {
            dir,
            config,
            progress: Arc::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            pip_lock: Arc::new(tokio::sync::Mutex::new(())),
            runner,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn config(&self) -> &PythonConfig {
        &self.config
    }

    pub fn is_ready(&self) -> bool {
        is_installed(&self.dir)
    }

    pub fn extra_packages(&self) -> Vec<String> {
        read_extra_packages(&self.dir)
    }

    pub fn status(&self) -> PythonWorkspaceStatus {
        let ready = self.is_ready();
        let (installing, error) = {
            let guard = lock_progress(&self.progress);
            match &*guard {
                InstallProgress::Installing => (true, None),
                InstallProgress::Failed { message, .. } => (false, Some(message.clone())),
                InstallProgress::Idle => (false, None),
            }
        };
        let python_version = if ready {
            read_python_version_marker(&self.dir)
        } else {
            None
        };
        PythonWorkspaceStatus {
            enabled: self.config.enabled,
            ready,
            installing,
            error,
            python_version,
            allow_dynamic_packages: self.config.allow_dynamic_packages,
            wheel_only: self.config.wheel_only,
            block_network: self.config.block_network,
            default_packages: default_packages(),
            extra_packages: self.extra_packages(),
        }
    }

    /// Best-effort background warmup at server boot (skipped in test mode).
    pub fn spawn_warmup(self: &Arc<Self>) {
        if std::env::var_os("SERABOT_TEST_MODE").is_some()
            || !self.config.enabled
            || !self.config.auto_install
            || self.is_ready()
        {
            return;
        }
        let ws = Arc::clone(self);
        tokio::spawn(async move {
            match ws.ensure_ready().await {
                Ok(_) => tracing::info!("Python workspace warmed up and ready"),
                Err(error) => tracing::warn!(%error, "Python workspace warmup failed"),
            }
        });
    }

    /// Synchronous install used in tests or explicit provisioning.
    pub fn install_sync(&self) -> std::result::Result<PathBuf, String> {
        let explicit =
            (!self.config.python_bin.trim().is_empty()).then(|| self.config.python_bin.trim());
        install(
            &self.dir,
            explicit,
            self.config.wheel_only,
            self.runner.as_ref(),
            INSTALL_TIMEOUT,
        )?;
        Ok(venv_python(&self.dir))
    }

    /// Write embedded `runner.py` if missing or stale and return its path.
    pub fn write_runner_script(&self) -> Result<PathBuf> {
        let path = self.dir.join("runner.py");
        write_if_changed(&path, RUNNER_PY).map_err(|e| {
            SeraError::Internal(format!(
                "could not write runner.py to {}: {e}",
                path.display()
            ))
        })?;
        Ok(path)
    }

    /// Write embedded `render_pdf_pages.py` if missing or stale and return its path.
    pub fn write_render_pages_script(&self) -> Result<PathBuf> {
        let path = self.dir.join("render_pdf_pages.py");
        write_if_changed(&path, RENDER_PDF_PAGES_PY).map_err(|e| {
            SeraError::Internal(format!(
                "could not write render_pdf_pages.py to {}: {e}",
                path.display()
            ))
        })?;
        Ok(path)
    }

    /// Ensure the managed Python venv is installed, awaiting any in-flight
    /// background installation cleanly (single-flight).
    pub async fn ensure_ready(&self) -> Result<PathBuf> {
        if !self.config.enabled {
            return Err(SeraError::Rejected {
                code: CODE_PYTHON_DISABLED,
                message: "Python workspace is disabled in [python] config".into(),
            });
        }
        if is_installed(&self.dir) {
            return Ok(venv_python(&self.dir));
        }

        let deadline = tokio::time::Instant::now() + INSTALL_TIMEOUT + Duration::from_secs(15);
        loop {
            let notified = self.notify.notified();
            let should_wait = {
                let mut progress = lock_progress(&self.progress);
                if is_installed(&self.dir) {
                    return Ok(venv_python(&self.dir));
                }
                match &*progress {
                    InstallProgress::Installing => true,
                    InstallProgress::Failed { message, at } if at.elapsed() < RETRY_COOLDOWN => {
                        return Err(SeraError::Rejected {
                            code: CODE_INSTALL_FAILED,
                            message: message.clone(),
                        });
                    }
                    _ => {
                        if !self.config.auto_install {
                            return Err(SeraError::Rejected {
                                code: CODE_INSTALL_FAILED,
                                message:
                                    "Python workspace venv is not installed and python.auto_install is false"
                                        .into(),
                            });
                        }
                        let dir = self.dir.clone();
                        let explicit = (!self.config.python_bin.trim().is_empty())
                            .then(|| self.config.python_bin.trim().to_owned());
                        let wheel_only = self.config.wheel_only;
                        let shared = Arc::clone(&self.progress);
                        let notify = Arc::clone(&self.notify);
                        let runner = Arc::clone(&self.runner);
                        *progress = InstallProgress::Installing;
                        let spawned = std::thread::Builder::new()
                            .name("python-workspace-install".into())
                            .spawn(move || {
                                let result = std::panic::catch_unwind(
                                    std::panic::AssertUnwindSafe(|| {
                                        install(
                                            &dir,
                                            explicit.as_deref(),
                                            wheel_only,
                                            runner.as_ref(),
                                            INSTALL_TIMEOUT,
                                        )
                                    }),
                                )
                                .unwrap_or_else(|_| {
                                    Err("The Python workspace installer stopped unexpectedly.".into())
                                });
                                {
                                    let mut guard = lock_progress(&shared);
                                    *guard = match result {
                                        Ok(()) => {
                                            tracing::info!(
                                                "installed SeraBot managed Python workspace packages"
                                            );
                                            InstallProgress::Idle
                                        }
                                        Err(reason) => {
                                            let message = format!(
                                                "Installing SeraBot Python workspace failed. {reason}"
                                            );
                                            tracing::warn!(%message, "Python workspace install failed");
                                            InstallProgress::Failed {
                                                message,
                                                at: Instant::now(),
                                            }
                                        }
                                    };
                                }
                                notify.notify_waiters();
                            });
                        if let Err(err) = spawned {
                            *progress = InstallProgress::Idle;
                            self.notify.notify_waiters();
                            return Err(SeraError::Rejected {
                                code: CODE_INSTALL_FAILED,
                                message: format!(
                                    "Could not start the Python workspace installer: {err}"
                                ),
                            });
                        }
                        true
                    }
                }
            };

            if should_wait {
                if tokio::time::timeout_at(deadline, notified).await.is_err() {
                    return Err(SeraError::Rejected {
                        code: CODE_INSTALL_FAILED,
                        message: "Timed out waiting for Python workspace installation.".into(),
                    });
                }
                if is_installed(&self.dir) {
                    return Ok(venv_python(&self.dir));
                }
            }
        }
    }

    /// Ensure extra PyPI wheels are installed into the workspace venv.
    /// Returns the list of newly installed package specs.
    pub async fn ensure_packages(&self, packages: &[String]) -> Result<Vec<String>> {
        if packages.is_empty() {
            return Ok(Vec::new());
        }
        if !self.config.enabled {
            return Err(SeraError::Rejected {
                code: CODE_PYTHON_DISABLED,
                message: "Python workspace is disabled in [python] config".into(),
            });
        }
        if packages.len() > MAX_PACKAGES_PER_CALL {
            return Err(SeraError::Validation(format!(
                "at most {MAX_PACKAGES_PER_CALL} packages may be requested per call"
            )));
        }

        let mut validated = Vec::with_capacity(packages.len());
        let mut seen = HashSet::new();
        for raw in packages {
            let pkg = validate_package_spec(raw)?;
            if seen.insert(pkg.canonical_name.clone()) {
                validated.push(pkg);
            }
        }

        let defaults = default_canonical_names();
        let existing_extras: HashSet<String> = read_extra_packages(&self.dir)
            .into_iter()
            .filter_map(|line| validate_package_spec(&line).ok().map(|v| v.canonical_name))
            .collect();

        // Filter out already-known packages unless version constraint was specified
        // that isn't trivially satisfied by name match when no constraint is given.
        let mut to_install: Vec<ValidatedPackage> = Vec::new();
        for pkg in validated {
            let has_constraint = pkg.spec.contains(['=', '<', '>', '!', '~']);
            let already_listed = defaults.contains(&pkg.canonical_name)
                || existing_extras.contains(&pkg.canonical_name);
            if !has_constraint && already_listed {
                continue;
            }
            if has_constraint
                && default_packages()
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(&pkg.spec))
            {
                continue;
            }
            to_install.push(pkg);
        }

        if to_install.is_empty() {
            return Ok(Vec::new());
        }
        if !self.config.allow_dynamic_packages {
            let names: Vec<&str> = to_install.iter().map(|p| p.spec.as_str()).collect();
            return Err(SeraError::Rejected {
                code: CODE_DYNAMIC_DISABLED,
                message: format!(
                    "dynamic Python package installation is disabled ([python] allow_dynamic_packages = false); missing: {}",
                    names.join(", ")
                ),
            });
        }

        let python = self.ensure_ready().await?;
        let _guard = self.pip_lock.lock().await;

        // Re-check extra_packages after acquiring pip_lock in case a concurrent
        // call just installed the same package.
        let existing_now: HashSet<String> = read_extra_packages(&self.dir)
            .into_iter()
            .filter_map(|line| {
                validate_package_spec(&line)
                    .ok()
                    .map(|v| v.spec.to_ascii_lowercase())
            })
            .collect();
        let specs: Vec<String> = to_install
            .into_iter()
            .filter(|p| !existing_now.contains(&p.spec.to_ascii_lowercase()))
            .map(|p| p.spec)
            .collect();
        if specs.is_empty() {
            return Ok(Vec::new());
        }

        let dir = self.dir.clone();
        let wheel_only = self.config.wheel_only;
        let runner = Arc::clone(&self.runner);
        let specs_clone = specs.clone();

        tokio::task::spawn_blocking(move || {
            let mut args: Vec<&str> = vec![
                "-m",
                "pip",
                "install",
                "--disable-pip-version-check",
                "--no-input",
                "--no-cache-dir",
            ];
            if wheel_only {
                args.push("--only-binary=:all:");
            }
            for s in &specs_clone {
                args.push(s.as_str());
            }
            let out = runner
                .run(&python, &args, &dir, Duration::from_secs(180))
                .map_err(|e| SeraError::Internal(format!("pip install failed to launch: {e}")))?;
            if !out.success {
                return Err(SeraError::Validation(format!(
                    "pip install failed for [{}]: {}",
                    specs_clone.join(", "),
                    out.output
                )));
            }
            append_extra_packages(&dir, &specs_clone).map_err(|e| {
                SeraError::Internal(format!("failed to record extra packages: {e}"))
            })?;
            Ok::<_, SeraError>(())
        })
        .await
        .map_err(|e| SeraError::Internal(format!("pip task failed: {e}")))??;

        Ok(specs)
    }

    /// Check which of the given packages can be imported / resolved in the venv.
    pub async fn check_packages(
        &self,
        packages: &[String],
    ) -> Result<BTreeMap<String, Option<String>>> {
        let python = self.ensure_ready().await?;
        let mut names = Vec::new();
        for raw in packages.iter().take(25) {
            let v = validate_package_spec(raw)?;
            names.push(v.canonical_name);
        }
        let dir = self.dir.clone();
        let json_names = serde_json::to_string(&names)?;
        let out = tokio::task::spawn_blocking(move || {
            let script = "import importlib.metadata as m, json, sys\nnames = json.loads(sys.argv[1])\nout = {}\nfor n in names:\n  try:\n    out[n] = m.version(n)\n  except Exception:\n    out[n] = None\nprint(json.dumps(out))";
            run_isolated_python(&python, &["-c", script, &json_names], &dir, &[], 20, 16_000)
        })
        .await
        .map_err(|e| SeraError::Internal(format!("package check task failed: {e}")))??;
        if !out.success {
            return Err(SeraError::Internal(format!(
                "package check failed: {}",
                out.stderr
            )));
        }
        let map: BTreeMap<String, Option<String>> = serde_json::from_str(out.stdout.trim())
            .map_err(|e| SeraError::Internal(format!("invalid package check output: {e}")))?;
        Ok(map)
    }

    /// Render PDF pages to clean image bytes using `pypdfium2` via `render_pdf_pages.py`.
    pub async fn render_pdf_pages(
        &self,
        pdf_bytes: &[u8],
        format: &str,
        dpi: u32,
        max_pages: usize,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let python = self.ensure_ready().await?;
        let script = self.write_render_pages_script()?;
        let timeout_secs = self.config.clamped_timeout_secs();
        let pdf_owned = pdf_bytes.to_vec();
        let fmt = format.to_owned();

        tokio::task::spawn_blocking(move || {
            let tmp = tempfile::Builder::new()
                .prefix("serabot-py-pdfrender-")
                .tempdir()?;
            let pdf_path = tmp.path().join("input.pdf");
            let out_dir = tmp.path().join("out");
            std::fs::create_dir_all(&out_dir)?;
            std::fs::write(&pdf_path, &pdf_owned)?;

            let pdf_str = pdf_path.to_string_lossy().into_owned();
            let out_str = out_dir.to_string_lossy().into_owned();
            let dpi_str = dpi.clamp(72, 300).to_string();
            let max_str = max_pages.clamp(1, 30).to_string();
            let script_str = script.to_string_lossy().into_owned();

            let exec = run_isolated_python(
                &python,
                &[
                    &script_str,
                    "--pdf",
                    &pdf_str,
                    "--out-dir",
                    &out_str,
                    "--format",
                    &fmt,
                    "--dpi",
                    &dpi_str,
                    "--max-pages",
                    &max_str,
                ],
                tmp.path(),
                &[],
                timeout_secs,
                16_000,
            )?;
            if !exec.success {
                return Err(SeraError::Internal(format!(
                    "pypdfium2 PDF render failed: {}",
                    exec.stderr.trim()
                )));
            }
            let manifest: Value = serde_json::from_str(exec.stdout.trim())
                .map_err(|e| SeraError::Internal(format!("invalid render_pdf_pages JSON: {e}")))?;
            let pages = manifest
                .get("pages")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    SeraError::Internal("render_pdf_pages missing pages array".into())
                })?;
            let mut out = Vec::with_capacity(pages.len());
            for entry in pages {
                if let Some(fname) = entry.get("filename").and_then(Value::as_str) {
                    let safe = sanitize_filename(fname);
                    let path = out_dir.join(&safe);
                    if path.is_file() {
                        out.push((safe, std::fs::read(&path)?));
                    }
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| SeraError::Internal(format!("PDF page render task failed: {e}")))?
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PythonInputSpec {
    #[serde(default)]
    pub artifact: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PythonSavedArtifact {
    pub hash: String,
    pub filename: String,
    pub bytes: usize,
    pub mime: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PythonRunResult {
    pub stdout: String,
    pub stderr: String,
    pub packages_installed: Vec<String>,
    pub artifacts: Vec<PythonSavedArtifact>,
    pub staged_inputs: Vec<String>,
}

pub struct PythonRunParams<'a> {
    pub user_id: &'a str,
    pub conversation_id: Option<&'a str>,
    pub turn_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub source_tool: &'a str,
    pub code: &'a str,
    pub packages: &'a [String],
    pub inputs: &'a [PythonInputSpec],
    pub args: Option<&'a Value>,
    pub timeout_secs: Option<u64>,
    pub store: &'a Store,
    pub artifacts: &'a ArtifactStore,
    pub policy: &'a Policy,
    pub mirror: &'a LibraryMirror,
    pub inbox: &'a Path,
}

impl ManagedPythonWorkspace {
    /// Execute a Python script inside an isolated tempdir, stage UID-scoped inputs,
    /// enforce policy/safety scans on every produced output, and save artifacts.
    pub async fn execute_script(&self, params: PythonRunParams<'_>) -> Result<PythonRunResult> {
        if !self.config.enabled {
            return Err(SeraError::Rejected {
                code: CODE_PYTHON_DISABLED,
                message: "Python workspace is disabled in [python] config".into(),
            });
        }
        if params.code.trim().is_empty() {
            return Err(SeraError::Validation("code must not be empty".into()));
        }
        if params.code.chars().count() > MAX_SCRIPT_CHARS {
            return Err(SeraError::Validation(format!(
                "code exceeds {MAX_SCRIPT_CHARS} character limit"
            )));
        }
        if !params.policy.scan(params.code).allowed {
            return Err(SeraError::PolicyViolation);
        }
        if let Some(args_val) = params.args {
            scan_json_policy(args_val, params.policy)?;
        }
        if params.inputs.len() > MAX_INPUT_ITEMS {
            return Err(SeraError::Validation(format!(
                "at most {MAX_INPUT_ITEMS} input files may be staged per call"
            )));
        }

        let installed = self.ensure_packages(params.packages).await?;
        let python = self.ensure_ready().await?;
        let runner_script = self.write_runner_script()?;

        // Stage inputs UID-scoped on the Rust side before spawning Python.
        let mut staged: Vec<(String, Vec<u8>)> = Vec::with_capacity(params.inputs.len());
        let mut used_names: HashSet<String> = HashSet::new();
        let mut total_input_bytes = 0usize;

        for input in params.inputs {
            let (raw_name, bytes) = match (
                input
                    .artifact
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                input
                    .path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                (Some(hash), None) => {
                    if !params.store.user_owns_artifact(params.user_id, hash)? {
                        return Err(SeraError::Forbidden(format!(
                            "artifact '{hash}' does not belong to the acting user"
                        )));
                    }
                    let loaded = params.artifacts.load(hash)?;
                    (loaded.filename, loaded.bytes)
                }
                (None, Some(path)) => {
                    let resolved = crate::user_inbox::resolve(params.inbox, params.user_id, path)?;
                    let meta = std::fs::metadata(&resolved)?;
                    if !meta.is_file() {
                        return Err(SeraError::Validation("input path is not a file".into()));
                    }
                    if meta.len() as usize > MAX_INPUT_BYTES_TOTAL {
                        return Err(SeraError::Validation("input file is too large".into()));
                    }
                    let fname = resolved
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("input.bin")
                        .to_owned();
                    (fname, std::fs::read(&resolved)?)
                }
                _ => {
                    return Err(SeraError::Validation(
                        "each input must specify either 'artifact' or 'path'".into(),
                    ));
                }
            };
            total_input_bytes = total_input_bytes.saturating_add(bytes.len());
            if total_input_bytes > MAX_INPUT_BYTES_TOTAL {
                return Err(SeraError::Validation(
                    "total staged input size exceeds 100 MB limit".into(),
                ));
            }
            let target_base = input
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&raw_name);
            let mut safe = sanitize_filename(target_base);
            if used_names.contains(&safe) {
                let stem = Path::new(&safe)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
                    .to_owned();
                let ext = Path::new(&safe)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| format!(".{e}"))
                    .unwrap_or_default();
                let mut n = 2usize;
                loop {
                    let cand = format!("{stem}_{n}{ext}");
                    if !used_names.contains(&cand) {
                        safe = cand;
                        break;
                    }
                    n += 1;
                }
            }
            used_names.insert(safe.clone());
            staged.push((safe, bytes));
        }

        let staged_names: Vec<String> = staged.iter().map(|(n, _)| n.clone()).collect();
        let code_owned = params.code.to_owned();
        let args_bytes = serde_json::to_vec(params.args.unwrap_or(&json!({})))?;
        let block_network = self.config.block_network;
        let max_timeout = self.config.clamped_timeout_secs();
        let effective_timeout = params
            .timeout_secs
            .map(|t| t.clamp(5, max_timeout))
            .unwrap_or(max_timeout);
        let max_stdout = self.config.clamped_max_stdout_chars();
        let max_files = self.config.clamped_max_output_files();
        let max_bytes = self.config.clamped_max_output_bytes();

        let (exec, produced) = tokio::task::spawn_blocking(move || {
            let tmp = tempfile::Builder::new()
                .prefix("serabot-py-run-")
                .tempdir()?;
            let in_dir = tmp.path().join("in");
            let out_dir = tmp.path().join("out");
            let scratch_dir = tmp.path().join("tmp");
            std::fs::create_dir_all(&in_dir)?;
            std::fs::create_dir_all(&out_dir)?;
            std::fs::create_dir_all(&scratch_dir)?;

            for (name, bytes) in staged {
                std::fs::write(in_dir.join(name), bytes)?;
            }
            let script_path = tmp.path().join("script.py");
            let args_path = tmp.path().join("args.json");
            std::fs::write(&script_path, code_owned.as_bytes())?;
            std::fs::write(&args_path, &args_bytes)?;

            let runner_str = runner_script.to_string_lossy().into_owned();
            let script_str = script_path.to_string_lossy().into_owned();
            let work_str = tmp.path().to_string_lossy().into_owned();
            let args_str = args_path.to_string_lossy().into_owned();
            let block_flag = if block_network { "1" } else { "0" };

            let exec = run_isolated_python(
                &python,
                &[
                    &runner_str,
                    "--script",
                    &script_str,
                    "--work-dir",
                    &work_str,
                    "--args-json",
                    &args_str,
                    "--block-network",
                    block_flag,
                ],
                tmp.path(),
                &[],
                effective_timeout,
                max_stdout,
            )?;

            if !exec.success {
                return Ok::<_, SeraError>((exec, Vec::new()));
            }
            let collected = collect_safe_outputs(&out_dir, max_files, max_bytes)?;
            Ok((exec, collected))
        })
        .await
        .map_err(|e| SeraError::Internal(format!("Python run task failed: {e}")))??;

        if !exec.success {
            let err_tail = if !exec.stderr.trim().is_empty() {
                exec.stderr.trim()
            } else if !exec.stdout.trim().is_empty() {
                exec.stdout.trim()
            } else {
                "script exited with non-zero status"
            };
            return Err(SeraError::Validation(format!(
                "Python script failed (exit {:?}): {err_tail}",
                exec.exit_code
            )));
        }

        if !params.policy.scan(&exec.stdout).allowed || !params.policy.scan(&exec.stderr).allowed {
            return Err(SeraError::PolicyViolation);
        }

        // Scan and persist produced files into ArtifactStore.
        let mut saved_artifacts = Vec::with_capacity(produced.len());
        for (raw_name, bytes) in produced {
            let safe_name = sanitize_filename(&raw_name);
            if !params.policy.scan(&safe_name).allowed {
                return Err(SeraError::PolicyViolation);
            }
            let ext = Path::new(&safe_name)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            validate_output_safety(&safe_name, &ext, &bytes, params.policy)?;

            let stored = params.artifacts.save(
                &bytes,
                &safe_name,
                ArtifactMeta {
                    title: safe_name.clone(),
                    filename: safe_name.clone(),
                    language: Language::En,
                    source_artifact: None,
                    created_at: Utc::now(),
                },
            )?;
            if let Some(conv_id) = params.conversation_id {
                params.store.record_conversation_artifact(
                    params.user_id,
                    conv_id,
                    params.turn_id,
                    params.source_tool,
                    &stored.hash,
                    &stored.filename,
                    Some(&stored.filename),
                )?;
            }
            list_saved_artifact(&stored);
            let mime = mime_for_extension(&ext).to_owned();
            let _ = params
                .mirror
                .mirror(params.user_id, &stored.filename, &bytes, &mime)
                .await;
            saved_artifacts.push(PythonSavedArtifact {
                hash: stored.hash,
                filename: stored.filename,
                bytes: bytes.len(),
                mime,
            });
        }

        Ok(PythonRunResult {
            stdout: exec.stdout,
            stderr: exec.stderr,
            packages_installed: installed,
            artifacts: saved_artifacts,
            staged_inputs: staged_names,
        })
    }
}

fn collect_safe_outputs(
    out_dir: &Path,
    max_files: usize,
    max_total_bytes: usize,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut stack = vec![(out_dir.to_path_buf(), 0usize)];
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total_bytes = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if depth > 2 {
            continue;
        }
        let mut entries: Vec<_> = std::fs::read_dir(&dir)?
            .filter_map(std::result::Result::ok)
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if files.len() >= max_files {
                return Err(SeraError::Validation(format!(
                    "Python script produced more than {max_files} output files"
                )));
            }
            let len = meta.len() as usize;
            total_bytes = total_bytes.saturating_add(len);
            if total_bytes > max_total_bytes {
                return Err(SeraError::Validation(format!(
                    "Python script outputs exceed {} MB limit",
                    max_total_bytes / (1024 * 1024)
                )));
            }
            let fname = entry.file_name().to_string_lossy().into_owned();
            files.push((fname, std::fs::read(&path)?));
        }
    }
    Ok(files)
}

fn validate_output_safety(filename: &str, ext: &str, bytes: &[u8], policy: &Policy) -> Result<()> {
    match ext {
        "pdf" => {
            let info = pdf_ops::inspect(bytes)?;
            if info.dangerous {
                return Err(SeraError::Validation(format!(
                    "generated PDF '{filename}' failed active-content check: {}",
                    info.findings.join(", ")
                )));
            }
        }
        "docx" | "xlsx" | "xlsm" | "pptx" => {
            let cursor = std::io::Cursor::new(bytes);
            if let Ok(archive) = zip::ZipArchive::new(cursor) {
                for idx in 0..archive.len() {
                    if let Some(name) = archive.name_for_index(idx) {
                        let lower = name.to_ascii_lowercase();
                        if lower.contains("vbaproject") || lower.contains("activex") {
                            return Err(SeraError::Validation(format!(
                                "generated Office file '{filename}' contains forbidden macro/ActiveX part '{name}'"
                            )));
                        }
                    }
                }
            }
        }
        "txt" | "csv" | "tsv" | "md" | "json" | "html" | "htm" | "xml" | "svg" | "yaml" | "yml"
        | "py" => {
            if let Ok(text) = std::str::from_utf8(bytes)
                && !policy.scan(text).allowed
            {
                return Err(SeraError::PolicyViolation);
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn mime_for_extension(ext: &str) -> &'static str {
    match ext {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "md" => "text/markdown",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    let trimmed = cleaned.trim_matches(['.', '_']);
    if trimmed.is_empty() {
        "output.bin".into()
    } else {
        trimmed.to_owned()
    }
}

pub fn scan_json_policy(value: &Value, policy: &Policy) -> Result<()> {
    match value {
        Value::String(s) => {
            if !policy.scan(s).allowed {
                return Err(SeraError::PolicyViolation);
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_json_policy(item, policy)?;
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if !policy.scan(k).allowed {
                    return Err(SeraError::PolicyViolation);
                }
                scan_json_policy(v, policy)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tools: python_run & python_packages
// ---------------------------------------------------------------------------

pub struct PythonRunTool {
    workspace: Arc<ManagedPythonWorkspace>,
    artifacts: Arc<ArtifactStore>,
    store: Store,
    policy: Arc<Policy>,
    mirror: LibraryMirror,
    inbox: PathBuf,
}

impl PythonRunTool {
    pub fn new(
        workspace: Arc<ManagedPythonWorkspace>,
        artifacts: Arc<ArtifactStore>,
        store: Store,
        policy: Arc<Policy>,
        mirror: LibraryMirror,
        inbox: impl Into<PathBuf>,
    ) -> Self {
        Self {
            workspace,
            artifacts,
            store,
            policy,
            mirror,
            inbox: inbox.into(),
        }
    }
}

#[async_trait]
impl Tool for PythonRunTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PYTHON_RUN_TOOL.into(),
            description:
                "Run a Python 3 script inside SeraBot's managed Python workspace with full access \
                 to pre-installed PDF, Office, data, and chart libraries (reportlab, pypdf, \
                 pdfplumber, pypdfium2, fpdf2, python-docx, mammoth, openpyxl, xlsxwriter, pandas, \
                 numpy, python-pptx, matplotlib, pillow, qrcode, jinja2, beautifulsoup4, lxml, \
                 markdown, tabulate) plus on-demand PyPI wheels via 'packages'. Stage input \
                 artifacts/inbox files via 'inputs' (placed in IN_DIR), read JSON parameters via \
                 ARGS, and write any generated PDF/DOCX/XLSX/PPTX/PNG/CSV files to OUT_DIR — every \
                 file written to OUT_DIR is automatically stored as a member artifact and returned \
                 with its artifact_hash."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "code": {
                        "type": "string",
                        "description": "Python 3 script to execute. Use IN_DIR, OUT_DIR, WORK_DIR, and ARGS globals."
                    },
                    "packages": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Optional additional PyPI packages to ensure/install before running (e.g. ['seaborn', 'scipy'])."
                    },
                    "inputs": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "artifact": {"type": "string", "description": "Artifact hash owned by the acting user"},
                                "path": {"type": "string", "description": "Inbox path owned by the acting user"},
                                "filename": {"type": "string", "description": "Optional filename inside IN_DIR"}
                            },
                            "additionalProperties": false
                        },
                        "description": "Files to copy into IN_DIR before running"
                    },
                    "args": {
                        "type": "object",
                        "description": "Optional JSON object passed as ARGS global inside the script"
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "minimum": 5,
                        "maximum": 300,
                        "description": "Optional timeout in seconds"
                    }
                },
                "required": ["code"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let code = args
            .get("code")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("code is required".into()))?;
        let packages: Vec<String> = args
            .get("packages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let inputs: Vec<PythonInputSpec> = match args.get("inputs") {
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|e| SeraError::Validation(format!("invalid inputs array: {e}")))?,
            None => Vec::new(),
        };
        let script_args = args.get("args");
        let timeout_secs = args.get("timeout_secs").and_then(Value::as_u64);

        let started = Instant::now();
        let result = self
            .workspace
            .execute_script(PythonRunParams {
                user_id: &context.user_id,
                conversation_id: context.conversation_id.as_deref(),
                turn_id: context.turn_id.as_deref(),
                task_id: context.task_id.as_deref(),
                source_tool: PYTHON_RUN_TOOL,
                code,
                packages: &packages,
                inputs: &inputs,
                args: script_args,
                timeout_secs,
                store: &self.store,
                artifacts: &self.artifacts,
                policy: &self.policy,
                mirror: &self.mirror,
                inbox: &self.inbox,
            })
            .await?;

        let duration_ms = started.elapsed().as_millis() as u64;
        let hashes: Vec<&str> = result.artifacts.iter().map(|a| a.hash.as_str()).collect();
        self.store.record_audit(
            &context.actor,
            "python.run",
            Some(PYTHON_RUN_TOOL),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({
                "duration_ms": duration_ms,
                "packages_installed": result.packages_installed,
                "artifact_hashes": hashes,
            })),
        )?;

        let mut summary = String::new();
        if !result.packages_installed.is_empty() {
            summary.push_str(&format!(
                "installed packages: {}\n",
                result.packages_installed.join(", ")
            ));
        }
        if !result.artifacts.is_empty() {
            summary.push_str("produced artifacts:\n");
            for art in &result.artifacts {
                summary.push_str(&format!(
                    "- {} (artifact: {}, {} bytes, {})\n",
                    art.filename, art.hash, art.bytes, art.mime
                ));
            }
        }
        if !result.stdout.trim().is_empty() {
            summary.push_str("\nstdout:\n");
            summary.push_str(result.stdout.trim());
            summary.push('\n');
        }
        if !result.stderr.trim().is_empty() {
            summary.push_str("\nstderr:\n");
            summary.push_str(result.stderr.trim());
            summary.push('\n');
        }
        if summary.trim().is_empty() {
            summary = "Python script completed cleanly (no stdout or output files).".into();
        }

        let primary = result.artifacts.first();
        Ok(ToolOutput {
            content: summary,
            data: Some(serde_json::to_value(&result)?),
            artifact_path: primary.map(|a| format!("artifacts/{}", a.filename)),
            artifact_hash: primary.map(|a| a.hash.clone()),
            filename: primary.map(|a| a.filename.clone()),
            destination: None,
            cards: Vec::new(),
        })
    }
}

pub struct PythonPackagesTool {
    workspace: Arc<ManagedPythonWorkspace>,
    store: Store,
    policy: Arc<Policy>,
}

impl PythonPackagesTool {
    pub fn new(workspace: Arc<ManagedPythonWorkspace>, store: Store, policy: Arc<Policy>) -> Self {
        Self {
            workspace,
            store,
            policy,
        }
    }
}

#[async_trait]
impl Tool for PythonPackagesTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PYTHON_PACKAGES_TOOL.into(),
            description:
                "List pre-installed and extra Python libraries in SeraBot's workspace, check if \
                 specific packages are available, or install additional PyPI wheel packages on \
                 demand."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "check", "install"],
                        "description": "Action to perform (default list)"
                    },
                    "packages": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Package names/specs for 'check' or 'install'"
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        let packages: Vec<String> = args
            .get("packages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        match action {
            "list" => {
                let status = self.workspace.status();
                let content = format!(
                    "Python workspace enabled: {}, ready: {}, dynamic packages: {}\nDefault libraries: {}\nExtra libraries: {}",
                    status.enabled,
                    status.ready,
                    status.allow_dynamic_packages,
                    status.default_packages.join(", "),
                    if status.extra_packages.is_empty() {
                        "(none)".to_owned()
                    } else {
                        status.extra_packages.join(", ")
                    }
                );
                Ok(ToolOutput {
                    content,
                    data: Some(serde_json::to_value(&status)?),
                    ..ToolOutput::default()
                })
            }
            "check" => {
                if packages.is_empty() {
                    return Err(SeraError::Validation(
                        "packages array is required for check".into(),
                    ));
                }
                let versions = self.workspace.check_packages(&packages).await?;
                Ok(ToolOutput {
                    content: serde_json::to_string_pretty(&versions)?,
                    data: Some(serde_json::to_value(&versions)?),
                    ..ToolOutput::default()
                })
            }
            "install" => {
                if packages.is_empty() {
                    return Err(SeraError::Validation(
                        "packages array is required for install".into(),
                    ));
                }
                let installed = self.workspace.ensure_packages(&packages).await?;
                if !installed.is_empty() {
                    self.store.record_audit(
                        &context.actor,
                        "python.pip_install",
                        Some(PYTHON_PACKAGES_TOOL),
                        context.task_id.as_deref(),
                        None,
                        None,
                        Some(self.policy.version()),
                        Some(&json!({ "packages": installed })),
                    )?;
                }
                let msg = if installed.is_empty() {
                    "All requested Python packages are already available.".to_owned()
                } else {
                    format!("Installed Python packages: {}", installed.join(", "))
                };
                Ok(ToolOutput {
                    content: msg,
                    data: Some(json!({ "installed": installed })),
                    ..ToolOutput::default()
                })
            }
            other => Err(SeraError::Validation(format!(
                "unsupported python_packages action: {other}"
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Internal venv installer helpers
// ---------------------------------------------------------------------------

fn lock_progress(progress: &Mutex<InstallProgress>) -> std::sync::MutexGuard<'_, InstallProgress> {
    progress
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn venv_python(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("venv/Scripts/python.exe")
    } else {
        dir.join("venv/bin/python")
    }
}

fn marker_path(dir: &Path) -> PathBuf {
    dir.join("venv").join(MARKER_FILE)
}

fn version_marker_path(dir: &Path) -> PathBuf {
    dir.join("venv").join(".serabot-python-version")
}

fn requirements_hash() -> String {
    hex::encode(Sha256::digest(REQUIREMENTS_TXT.as_bytes()))
}

fn is_installed(dir: &Path) -> bool {
    venv_python(dir).is_file()
        && std::fs::read_to_string(marker_path(dir))
            .is_ok_and(|marker| marker.trim() == requirements_hash())
}

fn read_python_version_marker(dir: &Path) -> Option<String> {
    std::fs::read_to_string(version_marker_path(dir))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_extra_packages(dir: &Path) -> Vec<String> {
    let path = dir.join(EXTRA_PACKAGES_FILE);
    std::fs::read_to_string(path)
        .ok()
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn append_extra_packages(dir: &Path, newly_installed: &[String]) -> std::io::Result<()> {
    let mut existing = read_extra_packages(dir);
    let mut seen: BTreeSet<String> = existing.iter().map(|s| s.to_ascii_lowercase()).collect();
    for pkg in newly_installed {
        if seen.insert(pkg.to_ascii_lowercase()) {
            existing.push(pkg.clone());
        }
    }
    write_if_changed(&dir.join(EXTRA_PACKAGES_FILE), &existing.join("\n"))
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

fn install(
    dir: &Path,
    explicit_python: Option<&str>,
    wheel_only: bool,
    runner: &dyn Runner,
    timeout: Duration,
) -> std::result::Result<(), String> {
    let deadline = Instant::now() + timeout;
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("Could not create {}: {err}", dir.display()))?;
    write_if_changed(&dir.join("requirements.txt"), REQUIREMENTS_TXT)
        .map_err(|err| format!("Could not write to {}: {err}", dir.display()))?;

    let (system, ver) = find_python(dir, explicit_python, runner, deadline)?;
    let step = |program: &Path, args: &[&str], what: &str| {
        let left = deadline.saturating_duration_since(Instant::now());
        match runner.run(program, args, dir, left) {
            Ok(out) if out.success => Ok(()),
            Ok(out) => Err(format!("{what} failed: {}", out.output)),
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => Err(format!(
                "{what} did not finish within the {}-second install limit.",
                timeout.as_secs()
            )),
            Err(err) => Err(format!("{what} could not be run: {err}")),
        }
    };

    step(&system, &["-c", "import venv, ensurepip"], "The venv check")?;

    let venv = dir.join("venv");
    if venv.exists() {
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
    let mut pip_args: Vec<&str> = vec![
        "-m",
        "pip",
        "install",
        "--disable-pip-version-check",
        "--no-input",
        "--no-cache-dir",
    ];
    if wheel_only {
        pip_args.push("--only-binary=:all:");
    }
    pip_args.extend(["-r", "requirements.txt"]);
    step(&python, &pip_args, "pip install")?;

    // Re-apply user's previously installed extra packages across venv rebuilds.
    let extras = read_extra_packages(dir);
    if !extras.is_empty() {
        let mut extra_args: Vec<&str> = vec![
            "-m",
            "pip",
            "install",
            "--disable-pip-version-check",
            "--no-input",
            "--no-cache-dir",
        ];
        if wheel_only {
            extra_args.push("--only-binary=:all:");
        }
        for e in &extras {
            extra_args.push(e.as_str());
        }
        step(&python, &extra_args, "pip install extra packages")?;
    }

    step(&python, &["-c", IMPORT_SCRIPT], "The package import check")?;
    let _ = write_if_changed(&version_marker_path(dir), &ver);
    write_if_changed(&marker_path(dir), &requirements_hash())
        .map_err(|err| format!("Could not record the install: {err}"))
}

fn find_python(
    dir: &Path,
    explicit_python: Option<&str>,
    runner: &dyn Runner,
    deadline: Instant,
) -> std::result::Result<(PathBuf, String), String> {
    let mut candidates: Vec<(String, Vec<&str>)> = Vec::new();
    if let Some(explicit) = explicit_python.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push((explicit.to_owned(), vec!["-c", PROBE_SCRIPT]));
    }
    for name in [
        "python3",
        "python",
        "python3.14",
        "python3.13",
        "python3.12",
        "python3.11",
        "python3.10",
    ] {
        candidates.push((name.to_owned(), vec!["-c", PROBE_SCRIPT]));
    }
    if cfg!(windows) {
        candidates.push(("py".to_owned(), vec!["-3", "-c", PROBE_SCRIPT]));
    }
    let mut too_old = None;
    for (program, args) in candidates {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(out) = runner.run(Path::new(&program), &args, dir, left) else {
            continue;
        };
        if !out.success {
            continue;
        }
        let mut lines = out.output.lines().map(str::trim);
        let Some(version_line) = lines.next() else {
            continue;
        };
        let Some(exe_line) = lines.next() else {
            continue;
        };
        if let Some((maj_s, min_s)) = version_line.split_once('.')
            && let (Ok(maj), Ok(min)) = (maj_s.parse::<u32>(), min_s.parse::<u32>())
        {
            if (maj, min) >= MIN_PYTHON {
                return Ok((PathBuf::from(exe_line), version_line.to_owned()));
            }
            too_old = Some(version_line.to_owned());
        }
    }
    if let Some(ver) = too_old {
        Err(format!(
            "Python {ver} is too old; Python {}.{} or newer is required.",
            MIN_PYTHON.0, MIN_PYTHON.1
        ))
    } else {
        Err(format!(
            "No Python {}.{} or newer interpreter was found on PATH.",
            MIN_PYTHON.0, MIN_PYTHON.1
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeRunner {
        fail_pip: bool,
        pip_calls: AtomicUsize,
    }

    impl FakeRunner {
        fn new(fail_pip: bool) -> Self {
            Self {
                fail_pip,
                pip_calls: AtomicUsize::new(0),
            }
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
            if args.contains(&PROBE_SCRIPT) {
                return Ok(RunOutput {
                    success: true,
                    output: "3.12\n/usr/bin/python3".into(),
                });
            }
            if args == ["-m", "venv", "venv"] {
                let py = venv_python(cwd);
                std::fs::create_dir_all(py.parent().unwrap())?;
                std::fs::write(&py, b"fake-python")?;
                return Ok(RunOutput {
                    success: true,
                    output: String::new(),
                });
            }
            if args.contains(&"pip") {
                self.pip_calls.fetch_add(1, Ordering::SeqCst);
                if self.fail_pip {
                    return Ok(RunOutput {
                        success: false,
                        output: "simulated pip failure".into(),
                    });
                }
            }
            Ok(RunOutput {
                success: true,
                output: String::new(),
            })
        }
    }

    #[test]
    fn package_spec_validator_accepts_pep508_and_rejects_injection() {
        for ok in [
            "seaborn",
            "scipy>=1.14.0",
            "python_dateutil==2.9.0",
            "scikit-learn~=1.5",
        ] {
            assert!(validate_package_spec(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "--index-url=https://evil.example",
            "-e",
            "pkg;rm -rf /",
            "git+https://github.com/a/b",
            "pkg@https://evil.example/x.whl",
            "../localpkg",
            "pkg with space",
            "pkg\nnewline",
        ] {
            assert!(validate_package_spec(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn single_flight_ensure_ready_awaits_and_shares_install() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeRunner::new(false));
        let ws = Arc::new(ManagedPythonWorkspace::with_runner(
            dir.path().join("pyws"),
            PythonConfig::default(),
            runner.clone(),
        ));
        let (r1, r2) = tokio::join!(ws.ensure_ready(), ws.ensure_ready());
        assert!(r1.is_ok(), "{r1:?}");
        assert!(r2.is_ok(), "{r2:?}");
        assert_eq!(runner.pip_calls.load(Ordering::SeqCst), 1);
        assert!(ws.is_ready());
    }

    #[tokio::test]
    async fn ensure_packages_skips_preinstalled_and_respects_toggle() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeRunner::new(false));
        let cfg = PythonConfig {
            allow_dynamic_packages: false,
            ..PythonConfig::default()
        };
        let ws = ManagedPythonWorkspace::with_runner(dir.path().join("pyws"), cfg, runner.clone());
        ws.install_sync().unwrap();

        // Already in default_packages() -> no network/pip call needed.
        let installed = ws
            .ensure_packages(&["reportlab".into(), "openpyxl".into()])
            .await
            .unwrap();
        assert!(installed.is_empty());

        // Missing package while allow_dynamic_packages = false -> rejected.
        let err = ws.ensure_packages(&["seaborn".into()]).await.unwrap_err();
        assert!(
            matches!(err, SeraError::Rejected { code, .. } if code == CODE_DYNAMIC_DISABLED),
            "{err:?}"
        );

        // With allow_dynamic_packages = true -> installs via pip and records extra_packages.txt.
        let runner2 = Arc::new(FakeRunner::new(false));
        let ws2 = ManagedPythonWorkspace::with_runner(
            dir.path().join("pyws2"),
            PythonConfig::default(),
            runner2.clone(),
        );
        let added = ws2
            .ensure_packages(&["seaborn>=0.13".into()])
            .await
            .unwrap();
        assert_eq!(added, vec!["seaborn>=0.13".to_owned()]);
        assert_eq!(ws2.extra_packages(), vec!["seaborn>=0.13".to_owned()]);
    }

    #[tokio::test]
    async fn python_run_tool_enforces_policy_and_uid_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let artifacts = Arc::new(ArtifactStore::new(dir.path().join("artifacts")).unwrap());
        let store = Store::open_in_memory(384).unwrap();
        let policy = Arc::new(Policy::from_text("ForbiddenWord"));
        let cfg = Config {
            base_dir: dir.path().to_path_buf(),
            ..Config::default()
        };
        let ws = Arc::new(ManagedPythonWorkspace::with_runner(
            dir.path().join("pyws"),
            cfg.python.clone(),
            Arc::new(FakeRunner::new(false)),
        ));
        let mirror = LibraryMirror::new(cfg, None);
        let tool = PythonRunTool::new(
            ws,
            artifacts.clone(),
            store.clone(),
            policy,
            mirror,
            dir.path().join("inbox"),
        );

        let context = ToolContext {
            user_id: crate::store::ADMIN_USER_ID.into(),
            actor: crate::store::ADMIN_USER_ID.into(),
            bot: "maker".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some("conv-py".into()),
            allowed_tools: [PYTHON_RUN_TOOL.to_owned()].into_iter().collect(),
            require_approval: HashSet::new(),
        };

        let policy_err = tool
            .execute(json!({ "code": "print('ForbiddenWord')" }), &context)
            .await
            .unwrap_err();
        assert!(matches!(policy_err, SeraError::PolicyViolation));

        let foreign_err = tool
            .execute(
                json!({
                    "code": "print('ok')",
                    "inputs": [{"artifact": "deadbeef"}]
                }),
                &context,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(foreign_err, SeraError::Forbidden(_)),
            "{foreign_err:?}"
        );
    }
}
