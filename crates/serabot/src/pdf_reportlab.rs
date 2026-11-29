//! Rich PDF builder: ReportLab in a SeraBot-managed Python venv, with a
//! pure-Rust `wordcraft_doc` + `wordcraft_pdf` fallback.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::domain::Language;
use crate::error::{Result, SeraError};
use crate::gateway::{Tool, ToolContext, ToolOutput, ToolSpec};
use crate::maker::{ArtifactMeta, ArtifactStore};
use crate::pdf_ops;
use crate::policy::Policy;
use crate::store::Store;

const BUILD_PDF_PY: &str = include_str!("../../../services/pdf_builder/build_pdf.py");
const REQUIREMENTS: &str = include_str!("../../../services/pdf_builder/requirements.txt");

pub const CODE_INSTALLING: &str = "pdf_builder_installing";
pub const CODE_INSTALL_FAILED: &str = "pdf_builder_install_failed";

const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
const RETRY_COOLDOWN: Duration = Duration::from_secs(60);
const MIN_PYTHON: (u32, u32) = (3, 10);
const OUTPUT_TAIL_BYTES: usize = 1500;
const MARKER_FILE: &str = ".serabot-requirements.sha256";
const PROBE_SCRIPT: &str =
    "import sys; print('%d.%d' % sys.version_info[:2]); print(sys.executable)";
const IMPORT_SCRIPT: &str = "import reportlab, PIL";
const INSTALLING_MESSAGE: &str = "SeraBot is installing the ReportLab PDF builder's Python packages. This can take a few minutes; try again shortly.";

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

/// Runs one installer command. Tests replace it so nothing touches the network.
pub trait Runner: Send + Sync {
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

/// Single-flight installer for `<data_dir>/pdf_builder/venv`.
pub struct ManagedPdfInstall {
    dir: PathBuf,
    explicit_python: Option<String>,
    progress: Arc<Mutex<Progress>>,
    runner: Arc<dyn Runner>,
}

impl ManagedPdfInstall {
    pub fn new(dir: PathBuf, explicit_python: Option<String>) -> Self {
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        Self {
            dir,
            explicit_python: explicit_python
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            progress: Arc::default(),
            runner: Arc::new(ProcessRunner),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_runner(
        dir: PathBuf,
        explicit_python: Option<String>,
        runner: Arc<dyn Runner>,
    ) -> Self {
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        Self {
            dir,
            explicit_python,
            progress: Arc::default(),
            runner,
        }
    }

    pub fn write_script(&self) -> Result<PathBuf> {
        let path = self.dir.join("build_pdf.py");
        write_if_changed(&path, BUILD_PDF_PY).map_err(|err| {
            SeraError::Internal(format!(
                "could not write build_pdf.py to {}: {err}",
                path.display()
            ))
        })?;
        Ok(path)
    }

    pub fn is_ready(&self) -> bool {
        is_installed(&self.dir)
    }

    /// Run the install synchronously (used in tests or explicit provisioning).
    pub fn install_sync(&self) -> std::result::Result<PathBuf, String> {
        install(
            &self.dir,
            self.explicit_python.as_deref(),
            self.runner.as_ref(),
            INSTALL_TIMEOUT,
        )?;
        Ok(venv_python(&self.dir))
    }

    /// Returns the ready venv python, or triggers a background install if `auto_install` is true.
    pub fn python(&self, auto_install: bool) -> Result<PathBuf> {
        let mut progress = lock(&self.progress);
        match &*progress {
            Progress::Installing => {
                return Err(SeraError::Rejected {
                    code: CODE_INSTALLING,
                    message: INSTALLING_MESSAGE.into(),
                });
            }
            Progress::Failed { message, at } if at.elapsed() < RETRY_COOLDOWN => {
                return Err(SeraError::Rejected {
                    code: CODE_INSTALL_FAILED,
                    message: message.clone(),
                });
            }
            _ => {}
        }
        if is_installed(&self.dir) {
            return Ok(venv_python(&self.dir));
        }
        if !auto_install {
            return Err(SeraError::Rejected {
                code: CODE_INSTALL_FAILED,
                message: "ReportLab venv is not installed and reportlab_auto_install is false"
                    .into(),
            });
        }
        let (dir, explicit, shared, runner) = (
            self.dir.clone(),
            self.explicit_python.clone(),
            self.progress.clone(),
            self.runner.clone(),
        );
        *progress = Progress::Installing;
        let spawned = std::thread::Builder::new()
            .name("pdf-builder-install".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    install(&dir, explicit.as_deref(), runner.as_ref(), INSTALL_TIMEOUT)
                }))
                .unwrap_or_else(|_| Err("The installer stopped unexpectedly.".into()));
                *lock(&shared) = match result {
                    Ok(()) => {
                        tracing::info!("installed ReportLab PDF builder packages");
                        Progress::Idle
                    }
                    Err(reason) => {
                        let message = format!("Installing ReportLab PDF builder failed. {reason}");
                        tracing::warn!(%message, "ReportLab PDF builder install failed");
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
                message: format!("Could not start the PDF builder installer: {err}"),
            });
        }
        Err(SeraError::Rejected {
            code: CODE_INSTALLING,
            message: INSTALLING_MESSAGE.into(),
        })
    }
}

fn lock(progress: &Mutex<Progress>) -> std::sync::MutexGuard<'_, Progress> {
    progress
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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

fn install(
    dir: &Path,
    explicit_python: Option<&str>,
    runner: &dyn Runner,
    timeout: Duration,
) -> std::result::Result<(), String> {
    let deadline = Instant::now() + timeout;
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("Could not create {}: {err}", dir.display()))?;
    write_if_changed(&dir.join("requirements.txt"), REQUIREMENTS)
        .map_err(|err| format!("Could not write to {}: {err}", dir.display()))?;

    let system = find_python(dir, explicit_python, runner, deadline)?;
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

fn find_python(
    dir: &Path,
    explicit_python: Option<&str>,
    runner: &dyn Runner,
    deadline: Instant,
) -> std::result::Result<PathBuf, String> {
    let mut candidates: Vec<(String, Vec<&str>)> = Vec::new();
    if let Some(explicit) = explicit_python {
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
                return Ok(PathBuf::from(exe_line));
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

// ---------------------------------------------------------------------------
// Spec types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MarginsSpec {
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverMetaItem {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoverSpec {
    pub eyebrow: Option<String>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    #[serde(default)]
    pub metadata: Vec<CoverMetaItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KpiItem {
    pub label: String,
    pub value: String,
    pub delta: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: Option<String>,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PdfBlockSpec {
    Heading {
        level: Option<u8>,
        text: String,
    },
    Paragraph {
        text: String,
    },
    Bullets {
        items: Vec<String>,
    },
    Numbered {
        items: Vec<String>,
    },
    Callout {
        title: Option<String>,
        text: String,
        tone: Option<String>,
    },
    KpiRow {
        items: Vec<KpiItem>,
    },
    Table {
        #[serde(default)]
        headers: Vec<String>,
        #[serde(default)]
        rows: Vec<Vec<String>>,
        col_widths: Option<Vec<f32>>,
    },
    BarChart {
        title: Option<String>,
        #[serde(default)]
        categories: Vec<String>,
        #[serde(default)]
        series: Vec<ChartSeries>,
    },
    LineChart {
        title: Option<String>,
        #[serde(default)]
        categories: Vec<String>,
        #[serde(default)]
        series: Vec<ChartSeries>,
    },
    Image {
        artifact: String,
        caption: Option<String>,
        width_pt: Option<f32>,
    },
    Divider,
    Spacer {
        height_pt: Option<f32>,
    },
    PageBreak,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PdfBuildSpec {
    pub filename: Option<String>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    pub date: Option<String>,
    pub page_size: Option<String>,
    pub orientation: Option<String>,
    pub margins_pt: Option<MarginsSpec>,
    pub accent_color: Option<String>,
    pub header: Option<String>,
    pub footer: Option<String>,
    pub page_numbers: Option<bool>,
    pub watermark: Option<String>,
    pub cover: Option<CoverSpec>,
    #[serde(default)]
    pub blocks: Vec<PdfBlockSpec>,
}

fn scan_text(policy: &Policy, text: &str, _label: &str) -> Result<()> {
    if !policy.scan(text).allowed {
        return Err(SeraError::PolicyViolation);
    }
    Ok(())
}

pub fn scan_spec_policy(spec: &PdfBuildSpec, policy: &Policy) -> Result<()> {
    if let Some(v) = &spec.filename {
        scan_text(policy, v, "filename")?;
    }
    if let Some(v) = &spec.title {
        scan_text(policy, v, "title")?;
    }
    if let Some(v) = &spec.subtitle {
        scan_text(policy, v, "subtitle")?;
    }
    if let Some(v) = &spec.author {
        scan_text(policy, v, "author")?;
    }
    if let Some(v) = &spec.date {
        scan_text(policy, v, "date")?;
    }
    if let Some(v) = &spec.header {
        scan_text(policy, v, "header")?;
    }
    if let Some(v) = &spec.footer {
        scan_text(policy, v, "footer")?;
    }
    if let Some(v) = &spec.watermark {
        scan_text(policy, v, "watermark")?;
    }
    if let Some(cover) = &spec.cover {
        if let Some(v) = &cover.eyebrow {
            scan_text(policy, v, "cover.eyebrow")?;
        }
        if let Some(v) = &cover.title {
            scan_text(policy, v, "cover.title")?;
        }
        if let Some(v) = &cover.subtitle {
            scan_text(policy, v, "cover.subtitle")?;
        }
        for item in &cover.metadata {
            scan_text(policy, &item.label, "cover.metadata.label")?;
            scan_text(policy, &item.value, "cover.metadata.value")?;
        }
    }
    for (idx, block) in spec.blocks.iter().enumerate() {
        let label = format!("blocks[{idx}]");
        match block {
            PdfBlockSpec::Heading { text, .. } | PdfBlockSpec::Paragraph { text } => {
                scan_text(policy, text, &label)?;
            }
            PdfBlockSpec::Bullets { items } | PdfBlockSpec::Numbered { items } => {
                for item in items {
                    scan_text(policy, item, &label)?;
                }
            }
            PdfBlockSpec::Callout { title, text, .. } => {
                if let Some(t) = title {
                    scan_text(policy, t, &label)?;
                }
                scan_text(policy, text, &label)?;
            }
            PdfBlockSpec::KpiRow { items } => {
                for item in items {
                    scan_text(policy, &item.label, &label)?;
                    scan_text(policy, &item.value, &label)?;
                    if let Some(d) = &item.delta {
                        scan_text(policy, d, &label)?;
                    }
                }
            }
            PdfBlockSpec::Table { headers, rows, .. } => {
                for h in headers {
                    scan_text(policy, h, &label)?;
                }
                for row in rows {
                    for cell in row {
                        scan_text(policy, cell, &label)?;
                    }
                }
            }
            PdfBlockSpec::BarChart {
                title,
                categories,
                series,
            }
            | PdfBlockSpec::LineChart {
                title,
                categories,
                series,
            } => {
                if let Some(t) = title {
                    scan_text(policy, t, &label)?;
                }
                for c in categories {
                    scan_text(policy, c, &label)?;
                }
                for s in series {
                    if let Some(n) = &s.name {
                        scan_text(policy, n, &label)?;
                    }
                }
            }
            PdfBlockSpec::Image { caption, .. } => {
                if let Some(c) = caption {
                    scan_text(policy, c, &label)?;
                }
            }
            PdfBlockSpec::Divider | PdfBlockSpec::Spacer { .. } | PdfBlockSpec::PageBreak => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Renderers
// ---------------------------------------------------------------------------

pub fn render_with_reportlab(
    python: &Path,
    script: &Path,
    spec: &PdfBuildSpec,
    images: &HashMap<String, Vec<u8>>,
    timeout_secs: u64,
) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let spec_path = dir.path().join("spec.json");
    let out_path = dir.path().join("out.pdf");
    let map_path = dir.path().join("images_map.json");

    let spec_json = serde_json::to_vec(spec)?;
    std::fs::write(&spec_path, spec_json)?;

    let mut path_map: BTreeMap<String, String> = BTreeMap::new();
    if !images.is_empty() {
        let img_dir = dir.path().join("images");
        std::fs::create_dir_all(&img_dir)?;
        for (idx, (hash, bytes)) in images.iter().enumerate() {
            let safe_name = format!("img_{idx}.bin");
            let file_path = img_dir.join(safe_name);
            std::fs::write(&file_path, bytes)?;
            path_map.insert(hash.clone(), file_path.to_string_lossy().into_owned());
        }
    }
    std::fs::write(&map_path, serde_json::to_vec(&path_map)?)?;

    let mut cmd = Command::new(python);
    cmd.arg("-I")
        .arg(script)
        .arg("--spec")
        .arg(&spec_path)
        .arg("--out")
        .arg(&out_path)
        .arg("--images-map")
        .arg(&map_path)
        .current_dir(dir.path())
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in RUN_ENV_ALLOWLIST {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| SeraError::Internal(format!("failed to start ReportLab builder: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SeraError::Internal(format!(
                "ReportLab PDF build timed out after {timeout_secs}s"
            )));
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    if !status.success() {
        let output = child.wait_with_output().ok();
        let stderr = output
            .as_ref()
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
            .unwrap_or_default();
        return Err(SeraError::Internal(format!(
            "ReportLab PDF build failed ({}): {stderr}",
            status
        )));
    }

    let pdf_bytes = std::fs::read(&out_path)?;
    let info = pdf_ops::inspect(&pdf_bytes)?;
    if info.dangerous {
        return Err(SeraError::Internal(format!(
            "generated PDF failed safety inspection: {}",
            info.findings.join(", ")
        )));
    }
    if info.page_count == 0 {
        return Err(SeraError::Internal("generated PDF has 0 pages".into()));
    }
    Ok(pdf_bytes)
}

#[cfg(feature = "docx")]
pub fn render_builtin_pdf(spec: &PdfBuildSpec) -> Result<Vec<u8>> {
    use crate::docx_ops::{self, DocxBlockSpec, DocxSpec};

    let make_block = |kind: &str, level: Option<u8>, text: Option<String>| DocxBlockSpec {
        kind: kind.into(),
        level,
        text,
        items: Vec::new(),
        header: Vec::new(),
        rows: Vec::new(),
    };

    let mut blocks: Vec<DocxBlockSpec> = Vec::new();
    if let Some(cover) = &spec.cover {
        if let Some(eyebrow) = &cover.eyebrow {
            blocks.push(make_block("paragraph", None, Some(eyebrow.clone())));
        }
        if let Some(t) = &cover.title {
            blocks.push(make_block("heading", Some(1), Some(t.clone())));
        }
        if let Some(sub) = &cover.subtitle {
            blocks.push(make_block("paragraph", None, Some(sub.clone())));
        }
        if !cover.metadata.is_empty() {
            let rows = cover
                .metadata
                .iter()
                .map(|m| vec![m.label.clone(), m.value.clone()])
                .collect();
            blocks.push(DocxBlockSpec {
                kind: "table".into(),
                level: None,
                text: None,
                items: Vec::new(),
                header: vec!["Field".into(), "Value".into()],
                rows,
            });
        }
        blocks.push(make_block("page_break", None, None));
    }

    for block in &spec.blocks {
        match block {
            PdfBlockSpec::Heading { level, text } => {
                blocks.push(make_block(
                    "heading",
                    Some(level.unwrap_or(1).clamp(1, 3)),
                    Some(text.clone()),
                ));
            }
            PdfBlockSpec::Paragraph { text } => {
                blocks.push(make_block("paragraph", None, Some(text.clone())));
            }
            PdfBlockSpec::Bullets { items } => {
                blocks.push(DocxBlockSpec {
                    kind: "bullets".into(),
                    level: None,
                    text: None,
                    items: items.clone(),
                    header: Vec::new(),
                    rows: Vec::new(),
                });
            }
            PdfBlockSpec::Numbered { items } => {
                blocks.push(DocxBlockSpec {
                    kind: "numbered".into(),
                    level: None,
                    text: None,
                    items: items.clone(),
                    header: Vec::new(),
                    rows: Vec::new(),
                });
            }
            PdfBlockSpec::Callout { title, text, .. } => {
                let combined = match title {
                    Some(t) if !t.trim().is_empty() => format!("{t}: {text}"),
                    _ => text.clone(),
                };
                blocks.push(make_block("paragraph", None, Some(combined)));
            }
            PdfBlockSpec::KpiRow { items } => {
                if !items.is_empty() {
                    let header = items.iter().map(|i| i.label.clone()).collect();
                    let row = items
                        .iter()
                        .map(|i| match &i.delta {
                            Some(d) => format!("{} ({d})", i.value),
                            None => i.value.clone(),
                        })
                        .collect();
                    blocks.push(DocxBlockSpec {
                        kind: "table".into(),
                        level: None,
                        text: None,
                        items: Vec::new(),
                        header,
                        rows: vec![row],
                    });
                }
            }
            PdfBlockSpec::Table { headers, rows, .. } => {
                blocks.push(DocxBlockSpec {
                    kind: "table".into(),
                    level: None,
                    text: None,
                    items: Vec::new(),
                    header: headers.clone(),
                    rows: rows.clone(),
                });
            }
            PdfBlockSpec::BarChart {
                title,
                categories,
                series,
            }
            | PdfBlockSpec::LineChart {
                title,
                categories,
                series,
            } => {
                if let Some(t) = title {
                    blocks.push(make_block("heading", Some(3), Some(t.clone())));
                }
                let mut header = vec!["Category".to_owned()];
                for (i, s) in series.iter().enumerate() {
                    header.push(
                        s.name
                            .clone()
                            .unwrap_or_else(|| format!("Series {}", i + 1)),
                    );
                }
                let max_len = categories
                    .len()
                    .max(series.iter().map(|s| s.values.len()).max().unwrap_or(0));
                let mut rows = Vec::with_capacity(max_len);
                for idx in 0..max_len {
                    let mut row = vec![
                        categories
                            .get(idx)
                            .cloned()
                            .unwrap_or_else(|| (idx + 1).to_string()),
                    ];
                    for s in series {
                        row.push(
                            s.values
                                .get(idx)
                                .map(|v| format!("{v:.2}"))
                                .unwrap_or_default(),
                        );
                    }
                    rows.push(row);
                }
                if !rows.is_empty() {
                    blocks.push(DocxBlockSpec {
                        kind: "table".into(),
                        level: None,
                        text: None,
                        items: Vec::new(),
                        header,
                        rows,
                    });
                }
            }
            PdfBlockSpec::Image { caption, .. } => {
                if let Some(c) = caption {
                    blocks.push(make_block("paragraph", None, Some(format!("[Image: {c}]"))));
                }
            }
            PdfBlockSpec::Divider | PdfBlockSpec::Spacer { .. } => {}
            PdfBlockSpec::PageBreak => {
                blocks.push(make_block("page_break", None, None));
            }
        }
    }

    if blocks.is_empty() {
        blocks.push(make_block(
            "paragraph",
            None,
            Some(spec.title.clone().unwrap_or_else(|| "Document".into())),
        ));
    }

    let docx_spec = DocxSpec {
        title: spec.title.clone().unwrap_or_else(|| "Document".into()),
        subtitle: spec.subtitle.clone(),
        language: Some(Language::En),
        blocks,
    };
    let docx_bytes = docx_ops::build(&docx_spec)?;
    let doc = wordcraft_docx::read(&docx_bytes)
        .map_err(|e| SeraError::Internal(format!("builtin PDF intermediate read failed: {e}")))?;
    wordcraft_pdf::export(&doc, &wordcraft_pdf::PdfOptions::default())
        .map_err(|e| SeraError::Internal(format!("builtin PDF export failed: {e}")))
}

#[cfg(not(feature = "docx"))]
pub fn render_builtin_pdf(_spec: &PdfBuildSpec) -> Result<Vec<u8>> {
    Err(SeraError::Internal(
        "builtin PDF renderer requires the docx feature".into(),
    ))
}

// ---------------------------------------------------------------------------
// Tool
// ---------------------------------------------------------------------------

pub struct PdfBuildTool {
    artifacts: Arc<ArtifactStore>,
    store: Store,
    policy: Arc<Policy>,
    config: Config,
    install: Arc<ManagedPdfInstall>,
}

impl PdfBuildTool {
    pub fn new(
        artifacts: Arc<ArtifactStore>,
        store: Store,
        policy: Arc<Policy>,
        config: Config,
    ) -> Self {
        let dir = config.path("data/pdf_builder");
        let explicit = if config.pdf.python_bin.trim().is_empty() {
            None
        } else {
            Some(config.pdf.python_bin.clone())
        };
        Self {
            artifacts,
            store,
            policy,
            config,
            install: Arc::new(ManagedPdfInstall::new(dir, explicit)),
        }
    }
}

fn sanitize_pdf_filename(raw: Option<&str>, title: Option<&str>) -> String {
    let base = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| title.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("document");
    let stem = Path::new(base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(80)
        .collect();
    let trimmed = cleaned.trim_matches('-');
    let final_stem = if trimmed.is_empty() {
        "document"
    } else {
        trimmed
    };
    format!("{final_stem}.pdf")
}

#[async_trait]
impl Tool for PdfBuildTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "pdf_build".into(),
            description:
                "Build a styled PDF from a structured JSON spec (cover, headings, paragraphs with \
                 **bold**/*italic*, bullets, numbered lists, callouts, KPI rows, tables, bar/line \
                 charts, artifact images, headers/footers, page numbers, watermarks). Uses \
                 ReportLab when enabled, or the built-in Rust PDF renderer."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "engine": {"type": "string", "enum": ["auto", "reportlab", "builtin"], "description": "Default auto"},
                    "filename": {"type": "string", "description": "Output filename (ending in .pdf)"},
                    "title": {"type": "string"},
                    "subtitle": {"type": "string"},
                    "author": {"type": "string"},
                    "date": {"type": "string"},
                    "page_size": {"type": "string", "enum": ["a4", "letter"]},
                    "orientation": {"type": "string", "enum": ["portrait", "landscape"]},
                    "accent_color": {"type": "string", "description": "Hex color like #1E3A5F"},
                    "header": {"type": "string"},
                    "footer": {"type": "string"},
                    "page_numbers": {"type": "boolean"},
                    "watermark": {"type": "string"},
                    "cover": {"type": "object"},
                    "margins_pt": {"type": "object"},
                    "blocks": {
                        "type": "array",
                        "description": "Ordered content blocks (heading, paragraph, bullets, numbered, callout, kpi_row, table, bar_chart, line_chart, image, divider, spacer, page_break)"
                    }
                },
                "required": ["blocks"],
                "additionalProperties": true
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let mut obj = args
            .as_object()
            .cloned()
            .ok_or_else(|| SeraError::Validation("arguments must be a JSON object".into()))?;
        let engine = obj
            .remove("engine")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "auto".to_owned());
        if !matches!(engine.as_str(), "auto" | "reportlab" | "builtin") {
            return Err(SeraError::Validation(format!(
                "unsupported engine: {engine}"
            )));
        }

        let spec: PdfBuildSpec = serde_json::from_value(Value::Object(obj))
            .map_err(|e| SeraError::Validation(format!("invalid pdf_build spec: {e}")))?;

        scan_spec_policy(&spec, &self.policy)?;

        // Resolve image artifact hashes UID-scoped.
        let mut images: HashMap<String, Vec<u8>> = HashMap::new();
        for block in &spec.blocks {
            if let PdfBlockSpec::Image { artifact, .. } = block {
                let hash = artifact.trim();
                if hash.is_empty() {
                    return Err(SeraError::Validation(
                        "image block artifact is empty".into(),
                    ));
                }
                if !images.contains_key(hash) {
                    if !self.store.user_owns_artifact(&context.user_id, hash)? {
                        return Err(SeraError::Forbidden(format!(
                            "image artifact '{hash}' is not owned by the acting user"
                        )));
                    }
                    let stored = self.artifacts.load(hash)?;
                    images.insert(hash.to_owned(), stored.bytes);
                }
            }
        }

        let use_reportlab = match engine.as_str() {
            "builtin" => false,
            "reportlab" => {
                if !self.config.pdf.reportlab_enabled {
                    return Err(SeraError::Rejected {
                        code: "reportlab_disabled",
                        message: "ReportLab PDF builder is disabled in [pdf] config".into(),
                    });
                }
                true
            }
            _ => self.config.pdf.reportlab_enabled,
        };

        let filename = sanitize_pdf_filename(spec.filename.as_deref(), spec.title.as_deref());
        let timeout_secs = self.config.pdf.clamped_timeout_secs();
        let (pdf_bytes, used_engine) = if use_reportlab {
            let python = self
                .install
                .python(self.config.pdf.reportlab_auto_install)?;
            let script = self.install.write_script()?;
            let spec_clone = spec.clone();
            let bytes = tokio::task::spawn_blocking(move || {
                render_with_reportlab(&python, &script, &spec_clone, &images, timeout_secs)
            })
            .await
            .map_err(|e| SeraError::Internal(format!("PDF build task failed: {e}")))??;
            (bytes, "reportlab")
        } else {
            let spec_clone = spec.clone();
            let bytes = tokio::task::spawn_blocking(move || render_builtin_pdf(&spec_clone))
                .await
                .map_err(|e| SeraError::Internal(format!("PDF build task failed: {e}")))??;
            (bytes, "builtin")
        };

        let info = pdf_ops::inspect(&pdf_bytes)?;
        let stored = self.artifacts.save(
            &pdf_bytes,
            &filename,
            ArtifactMeta {
                title: spec.title.clone().unwrap_or_else(|| filename.clone()),
                filename: filename.clone(),
                language: Language::En,
                source_artifact: None,
                created_at: Utc::now(),
            },
        )?;
        if let Some(conv_id) = context.conversation_id.as_deref() {
            self.store.record_conversation_artifact(
                &context.user_id,
                conv_id,
                context.turn_id.as_deref(),
                "pdf_build",
                &stored.hash,
                &stored.filename,
                spec.title.as_deref().or(Some(&stored.filename)),
            )?;
        }
        self.store.record_audit(
            &context.actor,
            "pdf.built",
            Some("pdf_build"),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({
                "artifact_hash": stored.hash,
                "filename": stored.filename,
                "engine": used_engine,
                "pages": info.page_count,
            })),
        )?;

        Ok(ToolOutput {
            content: format!(
                "built PDF ({used_engine})\nfilename: {}\nartifact: {}\npages: {}\n",
                stored.filename, stored.hash, info.page_count
            ),
            data: Some(json!({
                "artifact_hash": stored.hash,
                "filename": stored.filename,
                "engine": used_engine,
                "pages": info.page_count,
            })),
            artifact_path: Some(format!("artifacts/{}", stored.filename)),
            artifact_hash: Some(stored.hash),
            filename: Some(stored.filename),
            destination: None,
            cards: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    struct FakeRunner {
        fail_pip: bool,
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
            if args.contains(&"pip") && self.fail_pip {
                return Ok(RunOutput {
                    success: false,
                    output: "simulated pip failure".into(),
                });
            }
            Ok(RunOutput {
                success: true,
                output: String::new(),
            })
        }
    }

    #[test]
    fn managed_install_writes_marker_only_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let bad = ManagedPdfInstall::with_runner(
            dir.path().join("bad"),
            None,
            Arc::new(FakeRunner { fail_pip: true }),
        );
        assert!(bad.install_sync().is_err());
        assert!(!bad.is_ready());

        let good = ManagedPdfInstall::with_runner(
            dir.path().join("good"),
            None,
            Arc::new(FakeRunner { fail_pip: false }),
        );
        let py = good.install_sync().unwrap();
        assert!(py.is_file());
        assert!(good.is_ready());
    }

    #[test]
    fn builtin_renderer_produces_valid_pdf_and_tool_scans_policy() {
        let dir = tempfile::tempdir().unwrap();
        let artifacts = Arc::new(ArtifactStore::new(dir.path().join("artifacts")).unwrap());
        let store = Store::open_in_memory(384).unwrap();
        let policy = Arc::new(Policy::from_text("SecretTerm"));
        let config = Config {
            base_dir: dir.path().to_path_buf(),
            ..Config::default()
        };

        let tool = PdfBuildTool::new(artifacts.clone(), store.clone(), policy, config);
        let context = ToolContext {
            user_id: crate::store::ADMIN_USER_ID.to_owned(),
            actor: "owner".into(),
            bot: "maker".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some("conv-build".into()),
            allowed_tools: ["pdf_build".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let err = runtime
            .block_on(tool.execute(
                json!({
                    "title": "Public Report",
                    "blocks": [{"type": "paragraph", "text": "Contains SecretTerm inside"}]
                }),
                &context,
            ))
            .unwrap_err();
        assert!(matches!(err, SeraError::PolicyViolation), "{err:?}");

        let output = runtime
            .block_on(tool.execute(
                json!({
                    "filename": "quarterly-summary.pdf",
                    "title": "Quarterly Summary",
                    "blocks": [
                        {"type": "heading", "level": 1, "text": "Overview"},
                        {"type": "paragraph", "text": "Synthetic quarterly summary."}
                    ]
                }),
                &context,
            ))
            .unwrap();
        let hash = output.artifact_hash.unwrap();
        let stored = artifacts.load(&hash).unwrap();
        assert_eq!(stored.filename, "quarterly-summary.pdf");
        assert!(pdf_ops::inspect(&stored.bytes).unwrap().page_count >= 1);
        let conv = store
            .list_conversation_artifacts(crate::store::ADMIN_USER_ID, "conv-build")
            .unwrap();
        assert_eq!(conv.len(), 1);
    }
}
