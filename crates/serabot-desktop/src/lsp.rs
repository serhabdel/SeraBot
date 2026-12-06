//! Opt-in local `rust-analyzer` LSP client for the Desktop Projects workspace (v0.75.0).
//!
//! Security & containment invariants (`docs/specs/lsp-workspace.md`):
//! - Zero `unsafe` code (`unsafe_code = "forbid"` in `crates/serabot-desktop`).
//! - Explicit binary allowlist (`rust-analyzer` / `rust-analyzer.exe` only).
//! - Child environment cleared (`env_clear()`) and restricted to minimal toolchain variables.
//! - Content-Length framed JSON-RPC 2.0 capped at 4 MiB per message.
//! - Method allowlist (hover, definition, references, rename, sync, diagnostics).
//! - 10-minute idle shut-off.
//! - `WorkspaceEditPreview` validates strict containment under the project root; desktop UI
//!   applies edits strictly through `projects::write_file` (`PUT /v1/projects/{slug}/files/{*path}`).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

pub const MAX_LSP_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
pub const LSP_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const LSP_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

const ALLOWED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "TMP",
    "TEMP",
    "TMPDIR",
    "SystemRoot",
    "SystemDrive",
];

const ALLOWED_METHODS: &[&str] = &[
    "initialize",
    "initialized",
    "shutdown",
    "exit",
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/didSave",
    "textDocument/didClose",
    "textDocument/hover",
    "textDocument/definition",
    "textDocument/references",
    "textDocument/rename",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub file: String,
    pub severity: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspLocation {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspTextEdit {
    pub start_line: u32,
    pub start_char: u32,
    pub end_line: u32,
    pub end_char: u32,
    pub new_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceEditFile {
    pub rel_path: String,
    pub original: String,
    pub updated: String,
    pub edits_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceEditPreview {
    pub files: Vec<WorkspaceEditFile>,
}

/// Only allow launching `rust-analyzer` (or `rust-analyzer.exe` on Windows) without
/// parent-directory escapes or control characters.
pub fn validate_lsp_binary(path: &Path) -> Result<(), String> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("LSP binary path is empty or contains control characters".into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("LSP binary path must not contain '..' segments".into());
    }
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "LSP binary path has no filename".to_owned())?
        .to_ascii_lowercase();
    if fname != "rust-analyzer" && fname != "rust-analyzer.exe" {
        return Err(format!(
            "unsupported LSP binary '{fname}'; only rust-analyzer is permitted"
        ));
    }
    Ok(())
}

pub fn check_allowed_method(method: &str) -> Result<(), String> {
    if ALLOWED_METHODS.contains(&method) {
        Ok(())
    } else {
        Err(format!("LSP method '{method}' is not on the allowlist"))
    }
}

pub fn encode_frame(payload: &Value) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(payload).map_err(|e| format!("JSON encode error: {e}"))?;
    if json.len() > MAX_LSP_MESSAGE_BYTES {
        return Err(format!(
            "outgoing LSP message exceeds {MAX_LSP_MESSAGE_BYTES} byte cap"
        ));
    }
    let header = format!("Content-Length: {}\r\n\r\n", json.len());
    let mut frame = Vec::with_capacity(header.len() + json.len());
    frame.extend_from_slice(header.as_bytes());
    frame.extend_from_slice(&json);
    Ok(frame)
}

pub fn read_frame<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("LSP read error: {e}"))?;
        if read == 0 {
            if !saw_header {
                return Ok(None);
            }
            return Err("unexpected EOF in LSP header".into());
        }
        saw_header = true;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            let parsed = val
                .trim()
                .parse::<usize>()
                .map_err(|_| "invalid LSP Content-Length header".to_owned())?;
            if parsed > MAX_LSP_MESSAGE_BYTES {
                return Err(format!(
                    "incoming LSP message ({parsed} bytes) exceeds {MAX_LSP_MESSAGE_BYTES} byte limit"
                ));
            }
            content_length = Some(parsed);
        }
    }
    let len =
        content_length.ok_or_else(|| "missing Content-Length header in LSP frame".to_owned())?;
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .map_err(|e| format!("failed reading LSP body ({len} bytes): {e}"))?;
    let val: Value = serde_json::from_slice(&buf).map_err(|e| format!("invalid LSP JSON: {e}"))?;
    Ok(Some(val))
}

pub fn sanitize_rel_path(rel: &str) -> Result<String, String> {
    let clean = rel.replace('\\', "/");
    let trimmed = clean.trim_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("empty or control-character relative path".into());
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return Err(format!("invalid path segment in '{rel}'"));
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

fn normalize_path_lexical(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonical_or_lexical(path: &Path) -> PathBuf {
    let lex = normalize_path_lexical(path);
    if let Ok(canon) = std::fs::canonicalize(&lex) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur: Option<&Path> = Some(&lex);
    while let Some(p) = cur {
        if let Ok(canon) = std::fs::canonicalize(p) {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        if let Some(name) = p.file_name() {
            tail.push(name.to_os_string());
            cur = p.parent();
        } else {
            break;
        }
    }
    lex
}

pub fn file_uri_for(root: &Path, rel: &str) -> Result<String, String> {
    let clean_rel = sanitize_rel_path(rel)?;
    let mut full = normalize_path_lexical(root);
    for seg in clean_rel.split('/') {
        full.push(seg);
    }
    Url::from_file_path(&full)
        .map(|u| u.to_string())
        .map_err(|_| format!("could not form file URI for '{}'", full.display()))
}

pub fn rel_path_from_uri(root: &Path, uri: &str) -> Result<String, String> {
    let parsed = Url::parse(uri).map_err(|_| format!("invalid LSP URI: {uri}"))?;
    if parsed.scheme() != "file" {
        return Err(format!("LSP URI '{uri}' is not a file:// URI"));
    }
    let target = parsed
        .to_file_path()
        .map_err(|_| format!("could not convert file URI '{uri}' to path"))?;
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!(
            "LSP edit path '{}' contains '..'",
            target.display()
        ));
    }
    let norm_root = canonical_or_lexical(root);
    let norm_target = canonical_or_lexical(&target);
    let stripped = norm_target
        .strip_prefix(&norm_root)
        .map_err(|_| format!("LSP edit path '{}' escapes project root", target.display()))?;
    let mut segs = Vec::new();
    for comp in stripped.components() {
        match comp {
            Component::Normal(os) => segs.push(os.to_string_lossy().into_owned()),
            _ => {
                return Err(format!(
                    "LSP edit path '{}' has unsafe component",
                    target.display()
                ));
            }
        }
    }
    if segs.is_empty() {
        return Err("LSP URI points at workspace directory instead of a file".into());
    }
    Ok(segs.join("/"))
}

fn lsp_pos_to_byte_offset(text: &str, line: u32, utf16_col: u32) -> usize {
    let mut cur_line = 0u32;
    let mut line_start = 0usize;
    if line > 0 {
        for (idx, b) in text.bytes().enumerate() {
            if b == b'\n' {
                cur_line += 1;
                if cur_line == line {
                    line_start = idx + 1;
                    break;
                }
            }
        }
        if cur_line < line {
            return text.len();
        }
    }
    let line_slice = &text[line_start..];
    let line_end = line_slice.find('\n').unwrap_or(line_slice.len());
    let line_content = &line_slice[..line_end].trim_end_matches('\r');
    let mut units = 0u32;
    for (byte_idx, ch) in line_content.char_indices() {
        if units >= utf16_col {
            return line_start + byte_idx;
        }
        units += ch.len_utf16() as u32;
    }
    line_start + line_content.len()
}

pub fn apply_text_edits(original: &str, edits: &[LspTextEdit]) -> Result<String, String> {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let start = lsp_pos_to_byte_offset(original, e.start_line, e.start_char);
            let end = lsp_pos_to_byte_offset(original, e.end_line, e.end_char);
            if start > end {
                return Err("LSP text edit has inverted range".to_owned());
            }
            Ok((start, end, e.new_text.as_str()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    spans.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for pair in spans.windows(2) {
        // Since sorted descending by start: pair[1] ends before or at pair[0] start if non-overlapping.
        if pair[1].1 > pair[0].0 {
            return Err("LSP returned overlapping text edits".to_owned());
        }
    }
    let mut out = original.to_owned();
    for (start, end, replacement) in spans {
        out.replace_range(start..end, replacement);
    }
    Ok(out)
}

fn parse_text_edit(raw: &Value) -> Result<LspTextEdit, String> {
    let range = raw
        .get("range")
        .ok_or_else(|| "LSP TextEdit missing range".to_owned())?;
    let start = range
        .get("start")
        .ok_or_else(|| "LSP TextEdit missing start".to_owned())?;
    let end = range
        .get("end")
        .ok_or_else(|| "LSP TextEdit missing end".to_owned())?;
    let new_text = raw
        .get("newText")
        .and_then(Value::as_str)
        .ok_or_else(|| "LSP TextEdit missing newText".to_owned())?
        .to_owned();
    Ok(LspTextEdit {
        start_line: start.get("line").and_then(Value::as_u64).unwrap_or(0) as u32,
        start_char: start.get("character").and_then(Value::as_u64).unwrap_or(0) as u32,
        end_line: end.get("line").and_then(Value::as_u64).unwrap_or(0) as u32,
        end_char: end.get("character").and_then(Value::as_u64).unwrap_or(0) as u32,
        new_text,
    })
}

/// Convert an LSP `WorkspaceEdit` into a verified preview confined under `root`.
pub fn build_workspace_edit_preview<F>(
    root: &Path,
    workspace_edit: &Value,
    mut read_file: F,
) -> Result<WorkspaceEditPreview, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut by_file: HashMap<String, Vec<LspTextEdit>> = HashMap::new();
    if let Some(changes) = workspace_edit.get("changes").and_then(Value::as_object) {
        for (uri, raw_edits) in changes {
            let rel = rel_path_from_uri(root, uri)?;
            let arr = raw_edits
                .as_array()
                .ok_or_else(|| "LSP changes entry is not an array".to_owned())?;
            let list = by_file.entry(rel).or_default();
            for item in arr {
                list.push(parse_text_edit(item)?);
            }
        }
    }
    if let Some(doc_changes) = workspace_edit
        .get("documentChanges")
        .and_then(Value::as_array)
    {
        for entry in doc_changes {
            if entry.get("kind").is_some() {
                return Err("LSP resource file operations are not permitted".into());
            }
            let uri = entry
                .get("textDocument")
                .and_then(|td| td.get("uri"))
                .and_then(Value::as_str)
                .ok_or_else(|| "LSP documentChange missing textDocument.uri".to_owned())?;
            let rel = rel_path_from_uri(root, uri)?;
            let edits = entry
                .get("edits")
                .and_then(Value::as_array)
                .ok_or_else(|| "LSP documentChange missing edits".to_owned())?;
            let list = by_file.entry(rel).or_default();
            for item in edits {
                list.push(parse_text_edit(item)?);
            }
        }
    }
    let mut files = Vec::new();
    let mut keys: Vec<String> = by_file.keys().cloned().collect();
    keys.sort();
    for rel in keys {
        let edits = &by_file[&rel];
        let original = read_file(&rel)?;
        let updated = apply_text_edits(&original, edits)?;
        files.push(WorkspaceEditFile {
            rel_path: rel,
            original,
            updated,
            edits_count: edits.len(),
        });
    }
    Ok(WorkspaceEditPreview { files })
}

pub struct LspClient {
    root: PathBuf,
    stdin: Mutex<ChildStdin>,
    pending: Arc<Mutex<HashMap<i64, mpsc::Sender<Value>>>>,
    diagnostics: Arc<Mutex<HashMap<String, Vec<LspDiagnostic>>>>,
    next_id: AtomicI64,
    last_activity: Arc<Mutex<Instant>>,
    child: Mutex<Child>,
    _reader: Option<JoinHandle<()>>,
}

impl LspClient {
    pub fn start(binary_override: Option<&Path>, root: &Path) -> Result<Self, String> {
        let bin = match binary_override {
            Some(path) if !path.as_os_str().is_empty() => path.to_path_buf(),
            _ => {
                #[cfg(windows)]
                {
                    PathBuf::from("rust-analyzer.exe")
                }
                #[cfg(not(windows))]
                {
                    PathBuf::from("rust-analyzer")
                }
            }
        };
        validate_lsp_binary(&bin)?;
        let norm_root = canonical_or_lexical(root);
        let mut cmd = Command::new(&bin);
        cmd.current_dir(&norm_root)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for var in ALLOWED_ENV {
            if let Some(val) = std::env::var_os(var) {
                cmd.env(var, val);
            }
        }
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Could not launch {} ({e}). Install rust-analyzer or configure its path.",
                bin.display()
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "LSP process missing stdin".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "LSP process missing stdout".to_owned())?;

        let pending: Arc<Mutex<HashMap<i64, mpsc::Sender<Value>>>> = Arc::default();
        let diagnostics: Arc<Mutex<HashMap<String, Vec<LspDiagnostic>>>> = Arc::default();
        let reader_pending = Arc::clone(&pending);
        let reader_diags = Arc::clone(&diagnostics);
        let reader_root = norm_root.clone();

        let handle = std::thread::Builder::new()
            .name("serabot-lsp-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(msg)) = read_frame(&mut reader) {
                    if let Some(id) = msg.get("id").and_then(Value::as_i64)
                        && msg.get("method").is_none()
                    {
                        let sender = reader_pending
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&id));
                        if let Some(tx) = sender {
                            let _ = tx.send(msg);
                        }
                        continue;
                    }
                    if msg.get("method").and_then(Value::as_str)
                        == Some("textDocument/publishDiagnostics")
                        && let Some(params) = msg.get("params")
                        && let Some(uri) = params.get("uri").and_then(Value::as_str)
                        && let Ok(rel) = rel_path_from_uri(&reader_root, uri)
                    {
                        let list = parse_published_diagnostics(&rel, params);
                        if let Ok(mut map) = reader_diags.lock() {
                            if list.is_empty() {
                                map.remove(&rel);
                            } else {
                                map.insert(rel, list);
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("failed spawning LSP reader thread: {e}"))?;

        let client = Self {
            root: norm_root,
            stdin: Mutex::new(stdin),
            pending,
            diagnostics,
            next_id: AtomicI64::new(1),
            last_activity: Arc::new(Mutex::new(Instant::now())),
            child: Mutex::new(child),
            _reader: Some(handle),
        };
        client.initialize()?;
        Ok(client)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_idle(&self) -> bool {
        self.last_activity
            .lock()
            .map(|t| t.elapsed() >= LSP_IDLE_TIMEOUT)
            .unwrap_or(false)
    }

    fn touch(&self) {
        if let Ok(mut t) = self.last_activity.lock() {
            *t = Instant::now();
        }
    }

    fn send_raw(&self, payload: &Value) -> Result<(), String> {
        let bytes = encode_frame(payload)?;
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| "LSP stdin mutex poisoned".to_owned())?;
        stdin
            .write_all(&bytes)
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("LSP write failed: {e}"))?;
        self.touch();
        Ok(())
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        check_allowed_method(method)?;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
    }

    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        check_allowed_method(method)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| "LSP pending map poisoned".to_owned())?;
            map.insert(id, tx);
        }
        if let Err(err) = self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })) {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&id);
            }
            return Err(err);
        }
        let resp = rx.recv_timeout(LSP_REQUEST_TIMEOUT).map_err(|_| {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&id);
            }
            format!("LSP request '{method}' timed out")
        })?;
        self.touch();
        if let Some(error) = resp.get("error") {
            let msg = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("LSP error");
            return Err(msg.to_owned());
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    fn initialize(&self) -> Result<(), String> {
        let root_uri = Url::from_file_path(&self.root)
            .map(|u| u.to_string())
            .map_err(|_| "could not encode workspace root URI".to_owned())?;
        let _ = self.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {
                    "textDocument": {
                        "hover": { "contentFormat": ["plaintext", "markdown"] },
                        "rename": { "prepareSupport": false }
                    }
                }
            }),
        )?;
        self.notify("initialized", json!({}))
    }

    pub fn did_open(&self, rel_path: &str, text: &str) -> Result<(), String> {
        let uri = file_uri_for(&self.root, rel_path)?;
        let lang = if rel_path.ends_with(".rs") {
            "rust"
        } else {
            "plaintext"
        };
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": lang,
                    "version": 1,
                    "text": text,
                }
            }),
        )
    }

    pub fn did_change(&self, rel_path: &str, version: i64, text: &str) -> Result<(), String> {
        let uri = file_uri_for(&self.root, rel_path)?;
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }],
            }),
        )
    }

    pub fn hover(&self, rel_path: &str, line: u32, column: u32) -> Result<Option<String>, String> {
        let uri = file_uri_for(&self.root, rel_path)?;
        let result = self.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": column },
            }),
        )?;
        Ok(extract_hover_text(&result))
    }

    pub fn definition(
        &self,
        rel_path: &str,
        line: u32,
        column: u32,
    ) -> Result<Vec<LspLocation>, String> {
        let uri = file_uri_for(&self.root, rel_path)?;
        let result = self.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": column },
            }),
        )?;
        Ok(parse_locations(&self.root, &result))
    }

    pub fn references(
        &self,
        rel_path: &str,
        line: u32,
        column: u32,
    ) -> Result<Vec<LspLocation>, String> {
        let uri = file_uri_for(&self.root, rel_path)?;
        let result = self.request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": column },
                "context": { "includeDeclaration": true },
            }),
        )?;
        Ok(parse_locations(&self.root, &result))
    }

    pub fn rename_preview<F>(
        &self,
        rel_path: &str,
        line: u32,
        column: u32,
        new_name: &str,
        read_file: F,
    ) -> Result<WorkspaceEditPreview, String>
    where
        F: FnMut(&str) -> Result<String, String>,
    {
        if new_name.trim().is_empty() || new_name.chars().any(char::is_control) {
            return Err("new identifier name must not be empty".into());
        }
        let uri = file_uri_for(&self.root, rel_path)?;
        let result = self.request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": column },
                "newName": new_name,
            }),
        )?;
        if result.is_null() {
            return Ok(WorkspaceEditPreview::default());
        }
        build_workspace_edit_preview(&self.root, &result, read_file)
    }

    pub fn all_diagnostics(&self) -> Vec<LspDiagnostic> {
        let Ok(map) = self.diagnostics.lock() else {
            return Vec::new();
        };
        let mut out: Vec<LspDiagnostic> = map.values().flatten().cloned().collect();
        out.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
        out
    }

    pub fn shutdown(&self) {
        let _ = self.request("shutdown", Value::Null);
        let _ = self.notify("exit", Value::Null);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn parse_published_diagnostics(rel: &str, params: &Value) -> Vec<LspDiagnostic> {
    let Some(arr) = params.get("diagnostics").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let msg = item.get("message").and_then(Value::as_str)?.to_owned();
            let sev_num = item.get("severity").and_then(Value::as_u64).unwrap_or(1);
            let severity = match sev_num {
                1 => "error",
                2 => "warning",
                _ => "note",
            }
            .to_owned();
            let start = item.get("range").and_then(|r| r.get("start"));
            let line = start
                .and_then(|s| s.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32
                + 1;
            let column = start
                .and_then(|s| s.get("character"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32
                + 1;
            let code = item.get("code").and_then(|c| {
                c.as_str()
                    .map(str::to_owned)
                    .or_else(|| c.as_i64().map(|n| n.to_string()))
            });
            Some(LspDiagnostic {
                file: rel.to_owned(),
                severity,
                line,
                column,
                message: msg,
                code,
            })
        })
        .collect()
}

fn extract_hover_text(result: &Value) -> Option<String> {
    let contents = result.get("contents")?;
    if let Some(s) = contents.as_str() {
        return (!s.trim().is_empty()).then(|| s.trim().to_owned());
    }
    if let Some(s) = contents.get("value").and_then(Value::as_str) {
        return (!s.trim().is_empty()).then(|| s.trim().to_owned());
    }
    if let Some(arr) = contents.as_array() {
        let joined: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .or_else(|| item.get("value").and_then(Value::as_str).map(str::to_owned))
            })
            .collect();
        let text = joined.join("\n\n");
        return (!text.trim().is_empty()).then(|| text.trim().to_owned());
    }
    None
}

fn parse_locations(root: &Path, result: &Value) -> Vec<LspLocation> {
    let items: Vec<&Value> = if let Some(arr) = result.as_array() {
        arr.iter().collect()
    } else if result.is_object() {
        vec![result]
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    for item in items {
        let uri = item
            .get("uri")
            .or_else(|| item.get("targetUri"))
            .and_then(Value::as_str);
        let range = item
            .get("range")
            .or_else(|| item.get("targetSelectionRange"))
            .or_else(|| item.get("targetRange"));
        let Some(uri) = uri else {
            continue;
        };
        let Ok(file) = rel_path_from_uri(root, uri) else {
            continue;
        };
        let start = range.and_then(|r| r.get("start"));
        let line = start
            .and_then(|s| s.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32
            + 1;
        let column = start
            .and_then(|s| s.get("character"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32
            + 1;
        out.push(LspLocation { file, line, column });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_rust_analyzer_binary_only() {
        assert!(validate_lsp_binary(Path::new("rust-analyzer")).is_ok());
        assert!(validate_lsp_binary(Path::new("rust-analyzer.exe")).is_ok());
        assert!(validate_lsp_binary(Path::new("/usr/bin/rust-analyzer")).is_ok());
        assert!(validate_lsp_binary(Path::new("bash")).is_err());
        assert!(validate_lsp_binary(Path::new("/tmp/../bin/rust-analyzer")).is_err());
        assert!(validate_lsp_binary(Path::new("")).is_err());
    }

    #[test]
    fn encodes_decodes_frames_and_rejects_oversize() {
        let payload = json!({"jsonrpc":"2.0","id":1,"method":"initialize"});
        let framed = encode_frame(&payload).unwrap();
        let mut cursor = BufReader::new(framed.as_slice());
        assert_eq!(read_frame(&mut cursor).unwrap().unwrap(), payload);
        assert_eq!(read_frame(&mut cursor).unwrap(), None);

        let huge = format!("Content-Length: {}\r\n\r\n", MAX_LSP_MESSAGE_BYTES + 1);
        let mut bad_cursor = BufReader::new(huge.as_bytes());
        assert!(read_frame(&mut bad_cursor).is_err());
    }

    #[test]
    fn workspace_edit_enforces_containment_and_applies_edits() {
        let dir = std::env::temp_dir().join(format!("serabot-lsp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let main_uri = file_uri_for(&dir, "src/main.rs").unwrap();
        let edit = json!({
            "changes": {
                main_uri: [
                    {
                        "range": {
                            "start": { "line": 0, "character": 3 },
                            "end": { "line": 0, "character": 6 }
                        },
                        "newText": "greet"
                    }
                ]
            }
        });
        let preview = build_workspace_edit_preview(&dir, &edit, |rel| {
            assert_eq!(rel, "src/main.rs");
            Ok("fn old() {}\n".into())
        })
        .unwrap();
        assert_eq!(preview.files.len(), 1);
        assert_eq!(preview.files[0].updated, "fn greet() {}\n");

        let outside = Url::from_file_path(std::env::temp_dir().join("outside.rs"))
            .unwrap()
            .to_string();
        let bad_edit = json!({
            "changes": {
                outside: [
                    {
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 1 }
                        },
                        "newText": "x"
                    }
                ]
            }
        });
        assert!(build_workspace_edit_preview(&dir, &bad_edit, |_| Ok("x".into())).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
