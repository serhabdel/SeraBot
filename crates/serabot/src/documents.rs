//! Document ingestion and provenance-preserving extraction.
//!
//! Supported inputs are digital PDFs (per-page text extraction through
//! `lopdf`), plain text and markdown. OCR is intentionally deferred: scanned or
//! image-only PDFs are rejected with an actionable error instead of silently
//! producing an empty document.
//!
//! Every document row belongs to the acting user (phase 2 scoping): ingestion
//! takes the user id and writes it on the document, lookups filter on it, and
//! chunks are reachable only through their user-scoped document. One user's
//! corpus is invisible to every other user.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use rusqlite::{ErrorCode, OptionalExtension, params};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::config::DocumentsConfig;
use crate::domain::new_id;
use crate::embeddings::{Embedder, MAX_TEXT_CHARS};
use crate::error::{Result, SeraError};
use crate::store::Store;

/// Conservative embedding batch bound for a 2 CPU / 4 GB host.
const EMBED_BATCH_SIZE: usize = 16;
const MAX_TITLE_CHARS: usize = 512;
const MAX_ERROR_CHARS: usize = 500;

/// Outcome of a single [`ingest_file`] call.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IngestResult {
    pub document_id: String,
    pub sha256: String,
    pub pages: usize,
    pub chunks: usize,
    pub duplicate: bool,
}

/// One file that could not be ingested while indexing a directory.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DirectoryFailure {
    pub path: PathBuf,
    pub error: String,
}

/// Outcome of [`index_directory`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DirectoryIndexReport {
    pub ingested: Vec<IngestResult>,
    pub failures: Vec<DirectoryFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocumentKind {
    Pdf,
    /// A scanned page or photographed document. There is no text layer to
    /// extract, so this kind always relies on the OCR fallback. The variant
    /// carries the concrete image mime so the OCR request is typed correctly.
    Image(&'static str),
    Text,
    Markdown,
    Csv,
    #[cfg(feature = "docx")]
    Docx,
    #[cfg(feature = "pptx")]
    Pptx,
    Xlsx,
}

impl DocumentKind {
    fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "pdf" => Some(Self::Pdf),
            "png" => Some(Self::Image("image/png")),
            "jpg" | "jpeg" => Some(Self::Image("image/jpeg")),
            "webp" => Some(Self::Image("image/webp")),
            "txt" => Some(Self::Text),
            "md" | "markdown" => Some(Self::Markdown),
            "csv" => Some(Self::Csv),
            #[cfg(feature = "docx")]
            "docx" => Some(Self::Docx),
            #[cfg(feature = "pptx")]
            "pptx" => Some(Self::Pptx),
            "xlsx" => Some(Self::Xlsx),
            _ => None,
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Image(mime) => mime,
            Self::Text => "text/plain",
            Self::Markdown => "text/markdown",
            Self::Csv => "text/csv",
            #[cfg(feature = "docx")]
            Self::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            #[cfg(feature = "pptx")]
            Self::Pptx => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            }
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        }
    }
}

/// Characters of extracted text one document may contribute to the index.
const MAX_INDEX_TEXT_CHARS: usize = 2_000_000;
/// Maximum pages accepted for full PDF extraction/ingestion.
const MAX_PDF_PAGES: usize = 2_000;

#[derive(Debug)]
struct PageText {
    page: usize,
    text: String,
}

#[derive(Debug)]
struct PlannedChunk {
    page: usize,
    ordinal: usize,
    text: String,
}

#[derive(Debug)]
struct ChunkRecord {
    id: String,
    text: String,
}

#[derive(Debug)]
struct ExistingDocument {
    id: String,
    status: String,
}

/// Ingest one document for the acting user.
///
/// The file is read once, bounded by `documents.max_bytes`, and hashed with
/// SHA-256. A document with the same hash that the acting user already
/// indexed is returned as a duplicate without re-embedding. A previously
/// failed document of the acting user with the same hash is replaced, which
/// gives the operator a safe retry path. Another user's document with the
/// same hash is invisible here: lookups filter by user.
///
/// Database writes happen in short transactions. No transaction or pooled
/// connection is held while the embedder is running.
pub async fn ingest_file(
    store: &Store,
    user_id: &str,
    embedder: &dyn Embedder,
    path: &Path,
    config: &DocumentsConfig,
    ocr: Option<&crate::config::Config>,
) -> Result<IngestResult> {
    validate_config(config)?;
    if embedder.dimension() != store.dimension() {
        return Err(SeraError::Config(format!(
            "embedder dimension {} does not match store dimension {}; reindex with matching configuration",
            embedder.dimension(),
            store.dimension()
        )));
    }

    let kind = DocumentKind::from_path(path).ok_or_else(|| {
        SeraError::Validation(format!(
            "unsupported document type for {}; supported types are .pdf, .png, .jpg, .jpeg, .webp, .txt, .md, .markdown, .csv, \
             .docx, .pptx and .xlsx",
            path.display()
        ))
    })?;

    let bytes = read_bounded(path, config.max_bytes).await?;
    if bytes.is_empty() {
        return Err(SeraError::Validation(
            "document is empty; refusing to ingest a 0-byte file".into(),
        ));
    }
    let sha256 = sha256_hex(&bytes);

    let existing = find_by_sha(store, user_id, &sha256)?;
    if let Some(document) = &existing {
        if document.status == "ready" {
            return duplicate_result(store, user_id, &document.id, sha256);
        }
        if document.status == "indexing" {
            return Err(SeraError::Validation(
                "document is currently being indexed; retry shortly".into(),
            ));
        }
    }

    // OCR is only worth a network call for formats that can lack a text layer,
    // and runs when either the operator enabled [ocr] or the acting member has
    // a connected OCR-capable provider account (such as Mistral).
    let supports_ocr = match kind {
        DocumentKind::Pdf | DocumentKind::Image(_) => true,
        #[cfg(feature = "pptx")]
        DocumentKind::Pptx => true,
        _ => false,
    };
    let ocr_config = ocr.filter(|full| {
        supports_ocr
            && (full.ocr.enabled || crate::ocr::user_has_ocr_credential(full, store, user_id))
    });
    let ocr_bytes = ocr_config.map(|_| bytes.clone());

    let extracted = extract_pages(kind, bytes).await;
    let mut pages = match (extracted, ocr_config) {
        (Ok(pages), _) => pages,
        // A scanned PDF or image-based PPTX has no text layer; that is exactly
        // the case OCR exists for, so fall through with no pages instead of failing.
        (Err(error), Some(_)) if is_empty_text_error(&error) => Vec::new(),
        (Err(error), _) => return Err(error),
    };

    if let (Some(full), Some(bytes)) = (ocr_config, ocr_bytes.as_deref()) {
        let empty_page_count = pages
            .iter()
            .filter(|page| page.text.trim().chars().count() < 20)
            .count();
        let needs_ocr = extracted_chars(&pages) < full.ocr.min_text_chars
            || (empty_page_count > 0
                && (empty_page_count * 10 >= pages.len().max(1) * 3 || pages.len() <= 5));
        if needs_ocr {
            #[cfg(feature = "pptx")]
            let ocr_result: Result<Vec<crate::ocr::OcrPage>> = if matches!(kind, DocumentKind::Pptx)
            {
                recognize_pptx_slides(full, store, user_id, bytes, &pages).await
            } else {
                crate::ocr::recognize_bytes_for_user(full, store, user_id, bytes, kind.mime()).await
            };
            #[cfg(not(feature = "pptx"))]
            let ocr_result: Result<Vec<crate::ocr::OcrPage>> =
                crate::ocr::recognize_bytes_for_user(full, store, user_id, bytes, kind.mime())
                    .await;
            match ocr_result {
                Ok(recognized) => {
                    pages = merge_ocr_pages(pages, recognized)?;
                }
                Err(error) => {
                    // The built-in extractor produced little or nothing and OCR
                    // failed: report why rather than indexing an empty document.
                    if pages.is_empty() {
                        return Err(error);
                    }
                    tracing::warn!(%error, "OCR fallback failed; indexing the extracted text");
                }
            }
        }
    }

    let page_count = pages.len().max(1);
    if pages.is_empty() {
        return Err(SeraError::Validation(
            "document contains no pages; refusing to create an empty document".into(),
        ));
    }
    cap_pages_text(&mut pages, MAX_INDEX_TEXT_CHARS);

    let planned = plan_chunks(pages, config.chunk_chars, config.chunk_overlap);
    if planned.is_empty() {
        return Err(empty_text_error());
    }
    let chunk_count = planned.len();

    // A failed attempt may have left chunks/vectors behind. Re-check the state
    // right before replacing it so a concurrent successful ingestion is never
    // purged by this one.
    if existing.is_some()
        && let Some(current) = find_by_sha(store, user_id, &sha256)?
    {
        if current.status != "failed" {
            return duplicate_result(store, user_id, &current.id, sha256);
        }
        purge_document(store, user_id, &current.id)?;
    }

    let source_path = tokio::fs::canonicalize(path)
        .await
        .unwrap_or_else(|_| path.to_path_buf());
    let title = document_title(path);
    let document_id = new_id();
    let now = now_string();

    let insert = {
        let connection = store.connection()?;
        connection.execute(
            "INSERT INTO documents(id, source_path, sha256, title, mime, pages, status, error, created_at, updated_at, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'indexing', NULL, ?7, ?7, ?8)",
            params![
                document_id,
                source_path.to_string_lossy(),
                sha256,
                title,
                kind.mime(),
                page_count as i64,
                now,
                user_id,
            ],
        )
    };
    if let Err(error) = insert {
        if is_constraint_violation(&error) {
            // Another ingestion of this user's corpus won the race for this hash.
            if let Some(document) = find_by_sha(store, user_id, &sha256)? {
                return duplicate_result(store, user_id, &document.id, sha256);
            }
        }
        return Err(SeraError::Database(error));
    }

    if let Err(error) =
        index_document(store, user_id, embedder, &document_id, planned, page_count).await
    {
        mark_failed(store, user_id, &document_id, &error);
        return Err(error);
    }

    Ok(IngestResult {
        document_id,
        sha256,
        pages: page_count,
        chunks: chunk_count,
        duplicate: false,
    })
}

/// List one level of `dir`, skipping hidden entries, directories, symlinks and
/// unsupported extensions. Results are sorted for deterministic ingestion.
pub fn indexable_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let entries = std::fs::read_dir(dir)?;
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() || !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_hidden(&entry, name.as_ref()) {
            continue;
        }
        let path = entry.path();
        if DocumentKind::from_path(&path).is_some() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Ingest every supported, non-hidden file directly inside `dir` for the
/// acting user.
///
/// This never recurses and never follows symlinks. Individual file failures are
/// reported instead of aborting the whole directory scan.
pub async fn index_directory(
    store: &Store,
    user_id: &str,
    embedder: &dyn Embedder,
    dir: &Path,
    config: &DocumentsConfig,
    ocr: Option<&crate::config::Config>,
) -> Result<DirectoryIndexReport> {
    let files = indexable_files(dir)?;
    let mut report = DirectoryIndexReport::default();
    for path in files {
        match ingest_file(store, user_id, embedder, &path, config, ocr).await {
            Ok(result) => report.ingested.push(result),
            Err(error) => report.failures.push(DirectoryFailure {
                path,
                error: error.to_string(),
            }),
        }
    }
    Ok(report)
}

fn validate_config(config: &DocumentsConfig) -> Result<()> {
    if config.max_bytes == 0 {
        return Err(SeraError::Config(
            "documents.max_bytes must be greater than zero".into(),
        ));
    }
    if config.chunk_chars == 0 {
        return Err(SeraError::Config(
            "documents.chunk_chars must be greater than zero".into(),
        ));
    }
    if config.chunk_overlap >= config.chunk_chars {
        return Err(SeraError::Config(
            "documents.chunk_overlap must be smaller than documents.chunk_chars".into(),
        ));
    }
    if config.chunk_chars > MAX_TEXT_CHARS {
        return Err(SeraError::Config(format!(
            "documents.chunk_chars must not exceed {MAX_TEXT_CHARS}"
        )));
    }
    Ok(())
}

async fn read_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let file = tokio::fs::File::open(path).await.map_err(|error| {
        SeraError::Validation(format!("cannot open {}: {error}", path.display()))
    })?;
    let metadata = file.metadata().await?;
    if !metadata.is_file() {
        return Err(SeraError::Validation(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    if metadata.len() > max_bytes {
        return Err(SeraError::Validation(format!(
            "document is {} bytes, exceeding documents.max_bytes ({} bytes)",
            metadata.len(),
            max_bytes
        )));
    }

    let capacity = usize::try_from(metadata.len())
        .unwrap_or(0)
        .min(16 * 1024 * 1024);
    let mut buffer = Vec::with_capacity(capacity);
    let mut reader = file.take(max_bytes.saturating_add(1));
    reader.read_to_end(&mut buffer).await?;
    if buffer.len() as u64 > max_bytes {
        return Err(SeraError::Validation(format!(
            "document exceeds documents.max_bytes ({} bytes)",
            max_bytes
        )));
    }
    Ok(buffer)
}

async fn extract_pages(kind: DocumentKind, bytes: Vec<u8>) -> Result<Vec<PageText>> {
    match kind {
        DocumentKind::Pdf => {
            let pages = tokio::task::spawn_blocking(move || extract_pdf_pages(bytes))
                .await
                .map_err(|error| {
                    SeraError::Internal(format!("PDF extraction task failed: {error}"))
                })??;
            Ok(pages)
        }
        // An image has no text layer by definition; the caller's OCR fallback
        // fills this page.
        DocumentKind::Image(_) => Ok(vec![PageText {
            page: 1,
            text: String::new(),
        }]),
        DocumentKind::Text | DocumentKind::Markdown => {
            let text = String::from_utf8(bytes).map_err(|_| {
                SeraError::Validation(
                    "text documents must be valid UTF-8; convert the file to UTF-8 first".into(),
                )
            })?;
            if text.trim().is_empty() {
                return Err(empty_text_error());
            }
            Ok(vec![PageText { page: 1, text }])
        }
        DocumentKind::Csv => {
            let text = String::from_utf8(bytes).map_err(|_| {
                SeraError::Validation(
                    "CSV documents must be valid UTF-8; convert the file to UTF-8 first".into(),
                )
            })?;
            extract_csv_pages(&text)
        }
        #[cfg(feature = "docx")]
        DocumentKind::Docx => {
            let sections = tokio::task::spawn_blocking(move || {
                crate::docx_ops::extract_section_pages(&bytes, MAX_INDEX_TEXT_CHARS)
            })
            .await
            .map_err(|error| SeraError::Internal(format!("DOCX task failed: {error}")))??;
            let pages: Vec<PageText> = sections
                .into_iter()
                .map(|(page, text)| PageText { page, text })
                .collect();
            if pages.iter().all(|page| page.text.trim().is_empty()) {
                return Err(empty_text_error());
            }
            Ok(pages)
        }
        #[cfg(feature = "pptx")]
        DocumentKind::Pptx => {
            let slides =
                tokio::task::spawn_blocking(move || crate::pptx_ops::extract_slide_pages(&bytes))
                    .await
                    .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;
            let pages: Vec<PageText> = slides
                .into_iter()
                .map(|(slide, text)| PageText { page: slide, text })
                .collect();
            if pages.iter().all(|page| page.text.trim().is_empty()) {
                return Err(empty_text_error());
            }
            Ok(pages)
        }
        DocumentKind::Xlsx => {
            let sheets = tokio::task::spawn_blocking(move || {
                crate::workbooks::extract_sheet_pages(&bytes, MAX_INDEX_TEXT_CHARS)
            })
            .await
            .map_err(|error| SeraError::Internal(format!("workbook task failed: {error}")))??;
            let pages: Vec<PageText> = sheets
                .into_iter()
                .map(|(page, text)| PageText { page, text })
                .collect();
            if pages.iter().all(|page| page.text.trim().is_empty()) {
                return Err(empty_text_error());
            }
            Ok(pages)
        }
    }
}

fn parse_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            fields.push(current.trim().to_owned());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    fields.push(current.trim().to_owned());
    fields
}

fn extract_csv_pages(text: &str) -> Result<Vec<PageText>> {
    const ROWS_PER_PAGE: usize = 100;
    let mut rows: Vec<Vec<String>> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .map(parse_csv_row)
        .collect();
    if rows.is_empty() {
        return Err(empty_text_error());
    }
    let headers = rows.remove(0);
    if rows.is_empty() {
        return Ok(vec![PageText {
            page: 1,
            text: headers.join(" | "),
        }]);
    }

    let mut pages = Vec::new();
    let mut written = 0usize;
    for (chunk_idx, chunk) in rows.chunks(ROWS_PER_PAGE).enumerate() {
        if written >= MAX_INDEX_TEXT_CHARS {
            break;
        }
        let mut page_text = String::new();
        for (offset, row) in chunk.iter().enumerate() {
            let row_num = chunk_idx * ROWS_PER_PAGE + offset + 2;
            let formatted = row
                .iter()
                .enumerate()
                .filter(|(_, val)| !val.is_empty())
                .map(|(col_idx, val)| {
                    headers
                        .get(col_idx)
                        .filter(|h| !h.is_empty())
                        .map_or_else(|| val.clone(), |h| format!("{h}: {val}"))
                })
                .collect::<Vec<_>>()
                .join(" | ");
            if formatted.is_empty() {
                continue;
            }
            let line = format!("Row {row_num}: {formatted}\n");
            let line_chars = line.chars().count();
            if written + line_chars > MAX_INDEX_TEXT_CHARS {
                break;
            }
            written += line_chars;
            page_text.push_str(&line);
        }
        if !page_text.trim().is_empty() {
            pages.push(PageText {
                page: chunk_idx + 1,
                text: page_text,
            });
        }
    }
    if pages.is_empty() {
        return Err(empty_text_error());
    }
    Ok(pages)
}

/// Text of a digital PDF, page by page as `(page number, text)`, for
/// `local_extract`.
/// Page texts of a digital PDF in page order, for a bounded read. At most
/// `max_pages` pages are extracted, and the walk stops as soon as `enough`
/// returns true for a page's text. The flag says whether pages were left
/// unread.
pub(crate) fn extract_pdf_page_texts_bounded(
    bytes: &[u8],
    max_pages: usize,
    enough: impl FnMut(&str) -> bool,
) -> Result<(Vec<(usize, String)>, bool)> {
    let (pages, more) = extract_pdf_pages_bounded(bytes, max_pages, enough)?;
    Ok((
        pages
            .into_iter()
            .map(|page| (page.page, page.text))
            .collect(),
        more,
    ))
}

/// Plain text of a digital PDF (all pages joined), for chat attachments.
pub fn extract_pdf_text(bytes: Vec<u8>) -> Result<String> {
    Ok(extract_pdf_pages(bytes)?
        .into_iter()
        .map(|page| page.text)
        .collect::<Vec<_>>()
        .join("\n"))
}

fn extract_pdf_pages(bytes: Vec<u8>) -> Result<Vec<PageText>> {
    Ok(extract_pdf_pages_bounded(&bytes, usize::MAX, |_| false)?.0)
}

/// Result of [`extract_pdf_page_range`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PdfPageRangeResult {
    pub total_pages: usize,
    pub pages: Vec<(usize, String)>,
    pub empty_pages: Vec<usize>,
    pub repeated_lines: Vec<String>,
    pub truncated: bool,
}

/// Decode a PDF string literal from UTF-16BE (`\xFE\xFF`), UTF-8, or WinAnsi.
fn decode_pdf_string_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_be_bytes(pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    const WINANSI_80_9F: [char; 32] = [
        '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}',
        '\u{017D}', '\u{FFFD}', '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    ];
    bytes
        .iter()
        .map(|&b| match b {
            0x00..=0x7F => b as char,
            0x80..=0x9F => WINANSI_80_9F[(b - 0x80) as usize],
            0xA0..=0xFF => char::from(b),
        })
        .collect()
}

/// Fallback PDF text extractor that walks `Tj`, `TJ`, `'`, and `"` content-stream
/// operators directly when `lopdf::Document::extract_text` fails or returns empty.
pub fn extract_pdf_page_literals(document: &lopdf::Document, page_id: lopdf::ObjectId) -> String {
    let Ok(raw_content) = document.get_page_content(page_id) else {
        return String::new();
    };
    let Ok(content) = lopdf::content::Content::decode(&raw_content) else {
        return String::new();
    };
    let mut out = String::new();
    for op in &content.operations {
        match op.operator.as_str() {
            "Tj" => {
                if let Some(lopdf::Object::String(bytes, _)) = op.operands.first() {
                    out.push_str(&decode_pdf_string_bytes(bytes));
                }
            }
            "'" => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if let Some(lopdf::Object::String(bytes, _)) = op.operands.first() {
                    out.push_str(&decode_pdf_string_bytes(bytes));
                }
            }
            "\"" => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if let Some(lopdf::Object::String(bytes, _)) = op.operands.get(2) {
                    out.push_str(&decode_pdf_string_bytes(bytes));
                }
            }
            "TJ" => {
                if let Some(lopdf::Object::Array(items)) = op.operands.first() {
                    for item in items {
                        match item {
                            lopdf::Object::String(bytes, _) => {
                                out.push_str(&decode_pdf_string_bytes(bytes));
                            }
                            lopdf::Object::Integer(n) if *n <= -120 => {
                                if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                                    out.push(' ');
                                }
                            }
                            lopdf::Object::Real(r)
                                if *r <= -120.0
                                    && !out.is_empty()
                                    && !out.ends_with(char::is_whitespace) =>
                            {
                                out.push(' ');
                            }
                            _ => {}
                        }
                    }
                }
            }
            "T*" | "ET" => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            "Td" | "TD" => {
                let ty = match op.operands.get(1) {
                    Some(lopdf::Object::Real(v)) => *v as f64,
                    Some(lopdf::Object::Integer(v)) => *v as f64,
                    _ => 0.0,
                };
                if ty.abs() > 1.0 && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    clean_extracted_text(&out)
}

fn extract_single_pdf_page(
    document: &lopdf::Document,
    page_number: u32,
    page_id: lopdf::ObjectId,
) -> String {
    let primary = catch_unwind(AssertUnwindSafe(|| document.extract_text(&[page_number])));
    if let Ok(Ok(raw_text)) = primary {
        let cleaned = clean_extracted_text(&raw_text);
        if !cleaned.trim().is_empty() {
            return cleaned;
        }
    }
    catch_unwind(AssertUnwindSafe(|| {
        extract_pdf_page_literals(document, page_id)
    }))
    .unwrap_or_default()
}

fn load_unencrypted_pdf(bytes: &[u8]) -> Result<(lopdf::Document, Vec<(u32, lopdf::ObjectId)>)> {
    let document = catch_unwind(AssertUnwindSafe(|| lopdf::Document::load_mem(bytes)))
        .map_err(|_| {
            SeraError::Validation(
                "malformed PDF: the parser aborted; the file is not a safe digital PDF".into(),
            )
        })?
        .map_err(|error| SeraError::Validation(format!("malformed PDF: {error}")))?;

    let encrypted = catch_unwind(AssertUnwindSafe(|| document.is_encrypted()))
        .map_err(|_| SeraError::Validation("malformed PDF: encryption check aborted".into()))?;
    if encrypted {
        return Err(SeraError::Validation(
            "PDF is encrypted; decrypt it before ingestion (encrypted PDFs are not supported)"
                .into(),
        ));
    }

    let page_entries: Vec<(u32, lopdf::ObjectId)> =
        catch_unwind(AssertUnwindSafe(|| document.get_pages()))
            .map_err(|_| {
                SeraError::Validation("malformed PDF: page tree traversal aborted".into())
            })?
            .into_iter()
            .collect();
    if page_entries.is_empty() {
        return Err(SeraError::Validation(
            "malformed PDF: no pages were found".into(),
        ));
    }
    Ok((document, page_entries))
}

/// [`extract_pdf_pages`] with a page cap and an early stop; see
/// [`extract_pdf_page_texts_bounded`]. The flag says whether pages were unread.
fn extract_pdf_pages_bounded(
    bytes: &[u8],
    max_pages: usize,
    mut enough: impl FnMut(&str) -> bool,
) -> Result<(Vec<PageText>, bool)> {
    let (document, page_entries) = load_unencrypted_pdf(bytes)?;

    let total = page_entries.len();
    if max_pages > MAX_PDF_PAGES && total > MAX_PDF_PAGES {
        return Err(SeraError::Validation(format!(
            "PDF has {total} pages, exceeding the {MAX_PDF_PAGES}-page limit"
        )));
    }
    let mut pages = Vec::with_capacity(total.min(max_pages));
    for (page_number, page_id) in page_entries.into_iter().take(max_pages) {
        let text = extract_single_pdf_page(&document, page_number, page_id);
        let stop = enough(&text);
        pages.push(PageText {
            page: page_number as usize,
            text,
        });
        if stop {
            break;
        }
    }
    let more = pages.len() < total;

    if pages.iter().all(|page| page.text.trim().is_empty()) {
        return Err(SeraError::Validation(
            "PDF contains no extractable text; it may be scanned or image-only. Connect a Mistral account or enable [ocr] in Settings to read scanned PDFs via OCR."
                .into(),
        ));
    }
    Ok((pages, more))
}

/// Extract a 1-based inclusive page range from a PDF with per-page fallback,
/// empty-page tracking, optional repeated header/footer deduplication, and
/// character-budget truncation.
pub fn extract_pdf_page_range(
    bytes: &[u8],
    start_page: usize,
    end_page: Option<usize>,
    max_chars: usize,
    deduplicate_headers: bool,
) -> Result<PdfPageRangeResult> {
    let (document, page_entries) = load_unencrypted_pdf(bytes)?;
    let total_pages = page_entries.len();
    let start = start_page.max(1);
    let end = end_page.unwrap_or(total_pages).min(total_pages);

    let mut pages: Vec<(usize, String)> = Vec::new();
    let mut empty_pages: Vec<usize> = Vec::new();

    if start <= end {
        for (page_number, page_id) in page_entries {
            let page_num = page_number as usize;
            if page_num < start || page_num > end {
                continue;
            }
            let text = extract_single_pdf_page(&document, page_number, page_id);
            let non_ws = text.chars().filter(|c| !c.is_whitespace()).count();
            if non_ws < 20 {
                empty_pages.push(page_num);
            }
            pages.push((page_num, text));
        }
    }

    let mut repeated_lines = Vec::new();
    let non_empty_pages: Vec<&(usize, String)> = pages
        .iter()
        .filter(|(page_num, _)| !empty_pages.contains(page_num))
        .collect();
    if deduplicate_headers && non_empty_pages.len() >= 3 {
        let non_empty_count = non_empty_pages.len();
        let mut line_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut line_order: Vec<String> = Vec::new();
        for (_, text) in &non_empty_pages {
            let mut seen_on_page = std::collections::HashSet::new();
            for raw_line in text.lines() {
                let trimmed = raw_line.trim();
                if trimmed.chars().count() <= 2 || !trimmed.chars().any(|c| c.is_alphabetic()) {
                    continue;
                }
                if seen_on_page.insert(trimmed.to_owned()) {
                    if !line_counts.contains_key(trimmed) {
                        line_order.push(trimmed.to_owned());
                    }
                    *line_counts.entry(trimmed.to_owned()).or_insert(0) += 1;
                }
            }
        }
        let mut strip_set = std::collections::HashSet::new();
        for line in line_order {
            let count = line_counts[&line];
            if count * 10 >= non_empty_count * 8 && line.chars().count() * count >= 180 {
                strip_set.insert(line.clone());
                repeated_lines.push(line);
            }
        }
        if !strip_set.is_empty() {
            for (_, text) in &mut pages {
                let filtered: Vec<&str> = text
                    .lines()
                    .filter(|line| !strip_set.contains(line.trim()))
                    .collect();
                *text = filtered.join("\n");
            }
        }
    }

    let mut truncated = false;
    let mut remaining = max_chars;
    let mut capped_pages = Vec::with_capacity(pages.len());
    for (page_num, text) in pages {
        if remaining == 0 {
            if !text.is_empty() {
                truncated = true;
            }
            continue;
        }
        let char_count = text.chars().count();
        if char_count <= remaining {
            remaining -= char_count;
            capped_pages.push((page_num, text));
        } else {
            let slice: String = text.chars().take(remaining).collect();
            remaining = 0;
            truncated = true;
            capped_pages.push((page_num, slice));
        }
    }

    Ok(PdfPageRangeResult {
        total_pages,
        pages: capped_pages,
        empty_pages,
        repeated_lines,
        truncated,
    })
}

fn collect_page_images(
    document: &lopdf::Document,
    page_id: lopdf::ObjectId,
    max_images: usize,
    max_image_bytes: usize,
    seen: &mut std::collections::HashSet<lopdf::ObjectId>,
    out: &mut Vec<(String, Vec<u8>)>,
) {
    let Ok(page_dict) = document.get_dictionary(page_id) else {
        return;
    };
    let resources = match page_dict.get(b"Resources") {
        Ok(lopdf::Object::Dictionary(dict)) => Some(dict),
        Ok(lopdf::Object::Reference(id)) => document.get_dictionary(*id).ok(),
        _ => None,
    };
    let Some(resources) = resources else {
        return;
    };
    let xobjects = match resources.get(b"XObject") {
        Ok(lopdf::Object::Dictionary(dict)) => Some(dict),
        Ok(lopdf::Object::Reference(id)) => document.get_dictionary(*id).ok(),
        _ => None,
    };
    let Some(xobjects) = xobjects else {
        return;
    };
    for (_, value) in xobjects.iter() {
        if out.len() >= max_images {
            break;
        }
        let Ok(obj_id) = value.as_reference() else {
            continue;
        };
        if !seen.insert(obj_id) {
            continue;
        }
        let Ok(lopdf::Object::Stream(stream)) = document.get_object(obj_id) else {
            continue;
        };
        let is_image = stream
            .dict
            .get(b"Subtype")
            .ok()
            .and_then(|o| o.as_name().ok())
            == Some(b"Image".as_slice());
        if !is_image {
            continue;
        }
        let raw = &stream.content;
        if raw.is_empty() || raw.len() > max_image_bytes {
            continue;
        }
        let mime = if raw.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "image/jpeg"
        } else if raw.starts_with(&[0x89, b'P', b'N', b'G']) {
            "image/png"
        } else {
            continue;
        };
        out.push((mime.to_owned(), raw.clone()));
    }
}

/// Extract bounded embedded JPEG/PNG page images from a PDF in pure Rust so
/// vision-capable models can inspect scanned/image-only PDFs directly in chat.
pub fn extract_pdf_images(
    bytes: &[u8],
    max_images: usize,
    max_image_bytes: usize,
) -> Vec<(String, Vec<u8>)> {
    if max_images == 0 || max_image_bytes == 0 {
        return Vec::new();
    }
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(document) = lopdf::Document::load_mem(bytes) else {
            return Vec::new();
        };
        if document.is_encrypted() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for page_id in document.get_pages().values().copied().take(20) {
            if out.len() >= max_images {
                break;
            }
            collect_page_images(
                &document,
                page_id,
                max_images,
                max_image_bytes,
                &mut seen,
                &mut out,
            );
        }
        out
    }))
    .unwrap_or_default()
}

/// Extract bounded embedded JPEG/PNG images only for PDF pages whose extracted
/// text has fewer than 20 characters, returning `(1_based_page, mime, bytes)`.
pub fn extract_pdf_images_for_empty_pages(
    bytes: &[u8],
    max_images: usize,
    max_image_bytes: usize,
) -> Vec<(usize, String, Vec<u8>)> {
    if max_images == 0 || max_image_bytes == 0 {
        return Vec::new();
    }
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(document) = lopdf::Document::load_mem(bytes) else {
            return Vec::new();
        };
        if document.is_encrypted() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (page_number, page_id) in document.get_pages().into_iter().take(20) {
            if out.len() >= max_images {
                break;
            }
            let text = extract_single_pdf_page(&document, page_number, page_id);
            if text.trim().chars().count() >= 20 {
                continue;
            }
            let mut page_images = Vec::new();
            collect_page_images(
                &document,
                page_id,
                max_images - out.len(),
                max_image_bytes,
                &mut seen,
                &mut page_images,
            );
            for (mime, img_bytes) in page_images {
                out.push((page_number as usize, mime, img_bytes));
            }
        }
        out
    }))
    .unwrap_or_default()
}

fn clean_extracted_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .chars()
        .filter(|&character| character == '\n' || character == '\t' || !character.is_control())
        .collect()
}

fn ocr_pages_to_page_texts(recognized: Vec<crate::ocr::OcrPage>) -> Result<Vec<PageText>> {
    let ocr_pages: Vec<PageText> = recognized
        .into_iter()
        .map(|page| PageText {
            page: page.index + 1,
            text: clean_extracted_text(&page.markdown),
        })
        .collect();
    if ocr_pages.iter().all(|page| page.text.trim().is_empty()) {
        return Err(SeraError::Validation(
            "OCR ran but found no text in the document".into(),
        ));
    }
    Ok(ocr_pages)
}

#[cfg(feature = "pptx")]
async fn recognize_pptx_slides(
    full: &crate::config::Config,
    store: &Store,
    user_id: &str,
    bytes: &[u8],
    existing: &[PageText],
) -> Result<Vec<crate::ocr::OcrPage>> {
    let owned = bytes.to_vec();
    let max_img_bytes = usize::try_from(full.ocr.max_bytes)
        .unwrap_or(usize::MAX)
        .min(10 * 1024 * 1024);
    let images = tokio::task::spawn_blocking(move || {
        crate::pptx_ops::extract_slide_images(&owned, 20, max_img_bytes)
    })
    .await
    .map_err(|error| SeraError::Internal(format!("PPTX image extraction failed: {error}")))?;

    if !images.is_empty() {
        let mut by_slide: std::collections::BTreeMap<usize, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut last_error: Option<SeraError> = None;
        for (slide_num, mime, img_bytes) in images {
            let needs_slide = existing.is_empty()
                || existing
                    .iter()
                    .find(|p| p.page == slide_num)
                    .is_none_or(|p| p.text.trim().chars().count() < 20);
            if !needs_slide {
                continue;
            }
            match crate::ocr::recognize_bytes_for_user(full, store, user_id, &img_bytes, &mime)
                .await
            {
                Ok(recognized) => {
                    let combined = recognized
                        .into_iter()
                        .map(|p| p.markdown)
                        .filter(|t| !t.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !combined.trim().is_empty() {
                        by_slide.entry(slide_num).or_default().push(combined);
                    }
                }
                Err(err) => {
                    last_error = Some(err);
                }
            }
        }
        let pages: Vec<crate::ocr::OcrPage> = by_slide
            .into_iter()
            .map(|(slide_num, parts)| crate::ocr::OcrPage {
                index: slide_num.saturating_sub(1),
                markdown: parts.join("\n"),
            })
            .collect();
        if !pages.is_empty() {
            return Ok(pages);
        }
        if let Some(err) = last_error {
            return Err(err);
        }
    }

    // Fallback when no raster slide images could be extracted: render to PDF if possible.
    let owned = bytes.to_vec();
    let pdf = tokio::task::spawn_blocking(move || {
        let pres = deckcraft_pptx::import(&owned)
            .map_err(|e| SeraError::Validation(format!("cannot read PPTX: {e}")))?;
        deckcraft_pdf::export(&pres, &deckcraft_pdf::PdfOptions::default())
            .map_err(|e| SeraError::Internal(format!("cannot render pptx to PDF: {e}")))
    })
    .await
    .map_err(|e| SeraError::Internal(format!("PPTX PDF render failed: {e}")))??;
    crate::ocr::recognize_bytes_for_user(full, store, user_id, &pdf, "application/pdf").await
}

fn merge_ocr_pages(
    existing: Vec<PageText>,
    recognized: Vec<crate::ocr::OcrPage>,
) -> Result<Vec<PageText>> {
    if existing.is_empty() {
        return ocr_pages_to_page_texts(recognized);
    }
    let mut ocr_by_page: std::collections::HashMap<usize, String> = recognized
        .into_iter()
        .map(|page| (page.index + 1, clean_extracted_text(&page.markdown)))
        .collect();
    let mut merged = Vec::with_capacity(existing.len());
    for mut page in existing {
        if page.text.trim().chars().count() < 20
            && let Some(ocr_text) = ocr_by_page.remove(&page.page)
            && !ocr_text.trim().is_empty()
        {
            page.text = ocr_text;
        }
        merged.push(page);
    }
    if merged.iter().all(|page| page.text.trim().is_empty()) {
        return Err(SeraError::Validation(
            "OCR ran but found no text in the document".into(),
        ));
    }
    Ok(merged)
}

fn cap_pages_text(pages: &mut Vec<PageText>, max_chars: usize) {
    let mut remaining = max_chars;
    let mut keep = 0usize;
    for page in pages.iter_mut() {
        if remaining == 0 {
            break;
        }
        let chars = page.text.chars().count();
        if chars <= remaining {
            remaining -= chars;
        } else {
            page.text = crate::util::truncate_chars(&page.text, remaining);
            remaining = 0;
        }
        keep += 1;
    }
    pages.truncate(keep);
}

fn plan_chunks(pages: Vec<PageText>, chunk_chars: usize, overlap: usize) -> Vec<PlannedChunk> {
    let mut chunks = Vec::new();
    let mut ordinal = 0usize;
    for page in pages {
        for (start, end) in chunk_ranges(&page.text, chunk_chars, overlap) {
            let text = page.text[start..end].trim();
            if text.is_empty() {
                continue;
            }
            chunks.push(PlannedChunk {
                page: page.page,
                ordinal,
                text: text.to_owned(),
            });
            ordinal += 1;
        }
    }
    chunks
}

/// Deterministic character-based ranges over UTF-8 text.
///
/// Chunks never exceed `chunk_chars` characters and consecutive chunks overlap
/// by at most `overlap` characters. Byte offsets are always char boundaries.
fn chunk_ranges(text: &str, chunk_chars: usize, overlap: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if text.is_empty() || chunk_chars == 0 {
        return ranges;
    }
    let overlap = overlap.min(chunk_chars.saturating_sub(1));
    let mut start = 0usize;
    while start < text.len() {
        let mut raw_end = start;
        for (count, (offset, character)) in text[start..].char_indices().enumerate() {
            if count == chunk_chars {
                break;
            }
            raw_end = start + offset + character.len_utf8();
        }
        if raw_end == start {
            break;
        }
        let mut end = raw_end;
        // Prefer ending on a whitespace boundary inside the second half of the
        // window when the hard cut would otherwise split a word.
        if raw_end < text.len()
            && text[raw_end..]
                .chars()
                .next()
                .is_some_and(|character| !character.is_whitespace())
            && let Some((ws_rel, _)) = text[start..raw_end]
                .char_indices()
                .rev()
                .find(|(_, character)| character.is_whitespace())
        {
            let ws_abs = start + ws_rel;
            if text[start..ws_abs].chars().count() >= chunk_chars / 2 {
                end = ws_abs;
            }
        }
        ranges.push((start, end));
        if end >= text.len() {
            break;
        }

        let mut next = end;
        for (backed_off, (offset, _)) in text[start..end].char_indices().rev().enumerate() {
            if backed_off >= overlap {
                break;
            }
            next = start + offset;
        }
        // If backing off lands inside a word, snap forward to the next word
        // start inside the window so the overlap chunk does not start mid-word.
        if next > start
            && next < end
            && text[..next]
                .chars()
                .next_back()
                .is_some_and(|character| !character.is_whitespace())
            && text[next..end]
                .chars()
                .next()
                .is_some_and(|character| !character.is_whitespace())
            && let Some((ws_rel, ws_char)) = text[next..end]
                .char_indices()
                .find(|(_, character)| character.is_whitespace())
        {
            let after_ws = next + ws_rel + ws_char.len_utf8();
            if let Some((word_rel, _)) = text[after_ws..end]
                .char_indices()
                .find(|(_, character)| !character.is_whitespace())
            {
                next = after_ws + word_rel;
            }
        }
        if next <= start {
            // Guarantee forward progress when the overlap covers the window.
            next = text[start..]
                .chars()
                .next()
                .map(|character| start + character.len_utf8())
                .unwrap_or(end);
        }
        start = next;
    }
    ranges
}

async fn index_document(
    store: &Store,
    user_id: &str,
    embedder: &dyn Embedder,
    document_id: &str,
    chunks: Vec<PlannedChunk>,
    pages: usize,
) -> Result<()> {
    let chunk_count = chunks.len();
    if chunk_count == 0 {
        return Err(empty_text_error());
    }
    let created_at = now_string();

    // 1. Persist chunks with page and document-wide ordinal in one transaction.
    let records = {
        let connection = store.connection()?;
        let transaction = connection.unchecked_transaction()?;
        let mut records = Vec::with_capacity(chunk_count);
        {
            let mut statement = transaction.prepare(
                "INSERT INTO chunks(id, document_id, page, ordinal, text, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for chunk in chunks {
                let id = new_id();
                statement.execute(params![
                    id,
                    document_id,
                    chunk.page as i64,
                    chunk.ordinal as i64,
                    chunk.text,
                    created_at,
                ])?;
                records.push(ChunkRecord {
                    id,
                    text: chunk.text,
                });
            }
        }
        transaction.commit()?;
        records
    };

    // 2. Embed bounded batches, then write each batch's vectors in its own
    //    transaction. No connection is held across the embedder await.
    let dimension = store.dimension();
    let mut embedded = 0usize;
    for batch in records.chunks(EMBED_BATCH_SIZE) {
        let texts: Vec<String> = batch.iter().map(|record| record.text.clone()).collect();
        let vectors = embedder.embed(texts).await?;
        if vectors.len() != batch.len() {
            return Err(SeraError::Internal(format!(
                "embedder returned {} vectors for {} chunks",
                vectors.len(),
                batch.len()
            )));
        }
        for vector in &vectors {
            if vector.len() != dimension {
                return Err(SeraError::Internal(format!(
                    "embedder returned dimension {} but the store is configured for {dimension}",
                    vector.len()
                )));
            }
            if vector.iter().any(|value| !value.is_finite()) {
                return Err(SeraError::Internal(
                    "embedder returned non-finite values".into(),
                ));
            }
        }

        let connection = store.connection()?;
        let transaction = connection.unchecked_transaction()?;
        {
            let mut statement = transaction
                .prepare("INSERT INTO chunk_vectors(chunk_id, embedding) VALUES (?1, ?2)")?;
            for (record, vector) in batch.iter().zip(vectors.iter()) {
                statement.execute(params![record.id, encode_vector(vector)])?;
            }
        }
        transaction.commit()?;
        embedded += batch.len();
    }
    if embedded != chunk_count {
        return Err(SeraError::Internal(format!(
            "embedded {embedded} of {chunk_count} chunks"
        )));
    }

    // 3. Only a fully indexed document is visible to retrieval.
    let connection = store.connection()?;
    let changed = connection.execute(
        "UPDATE documents SET status='ready', error=NULL, pages=?1, updated_at=?2 WHERE id=?3 AND user_id=?4",
        params![pages as i64, now_string(), document_id, user_id],
    )?;
    if changed != 1 {
        return Err(SeraError::Internal(
            "document disappeared while it was being indexed".into(),
        ));
    }
    Ok(())
}

/// The acting user's document with this content hash, if any.
fn find_by_sha(store: &Store, user_id: &str, sha256: &str) -> Result<Option<ExistingDocument>> {
    let connection = store.connection()?;
    Ok(connection
        .query_row(
            "SELECT id, status FROM documents WHERE sha256 = ?1 AND user_id = ?2",
            params![sha256, user_id],
            |row| {
                Ok(ExistingDocument {
                    id: row.get(0)?,
                    status: row.get(1)?,
                })
            },
        )
        .optional()?)
}

fn duplicate_result(
    store: &Store,
    user_id: &str,
    document_id: &str,
    sha256: String,
) -> Result<IngestResult> {
    let connection = store.connection()?;
    let (pages, chunks): (i64, i64) = connection.query_row(
        "SELECT COALESCE(d.pages, 0),
                (SELECT COUNT(*) FROM chunks c WHERE c.document_id = d.id)
         FROM documents d WHERE d.id = ?1 AND d.user_id = ?2",
        params![document_id, user_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(IngestResult {
        document_id: document_id.to_owned(),
        sha256,
        pages: usize::try_from(pages).unwrap_or(0),
        chunks: usize::try_from(chunks).unwrap_or(0),
        duplicate: true,
    })
}

/// Purge the acting user's failed document together with its chunks and
/// vectors. Chunks and vectors carry no user column: they are reachable only
/// through this user-scoped document row.
fn purge_document(store: &Store, user_id: &str, document_id: &str) -> Result<()> {
    let connection = store.connection()?;
    let transaction = connection.unchecked_transaction()?;
    let owned = transaction
        .query_row(
            "SELECT 1 FROM documents WHERE id = ?1 AND user_id = ?2",
            params![document_id, user_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if owned.is_none() {
        return Err(SeraError::NotFound(format!("document {document_id}")));
    }
    transaction.execute(
        "DELETE FROM chunk_vectors WHERE chunk_id IN (SELECT id FROM chunks WHERE document_id = ?1)",
        params![document_id],
    )?;
    transaction.execute(
        "DELETE FROM chunks WHERE document_id = ?1",
        params![document_id],
    )?;
    transaction.execute(
        "DELETE FROM documents WHERE id = ?1 AND user_id = ?2",
        params![document_id, user_id],
    )?;
    transaction.commit()?;
    Ok(())
}

fn mark_failed(store: &Store, user_id: &str, document_id: &str, error: &SeraError) {
    let message = truncate_chars(&error.to_string(), MAX_ERROR_CHARS);
    let result = store.connection().and_then(|connection| {
        connection.execute(
            "UPDATE documents SET status='failed', error=?1, updated_at=?2 WHERE id=?3 AND user_id=?4",
            params![message, now_string(), document_id, user_id],
        )?;
        Ok(())
    });
    if let Err(mark_error) = result {
        tracing::warn!(
            document_id = document_id,
            error = %mark_error,
            "could not mark document as failed"
        );
    }
}

fn is_constraint_violation(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(inner, _) if inner.code == ErrorCode::ConstraintViolation
    )
}

fn empty_text_error() -> SeraError {
    SeraError::Validation(
        "document contains no extractable text; scanned or image-only files require OCR - enable [ocr] and pick a provider in Settings"
            .into(),
    )
}

/// Whether an extraction error means "no text layer", which the OCR fallback
/// can rescue. Any other extraction failure is a real error and is returned.
fn is_empty_text_error(error: &SeraError) -> bool {
    matches!(error, SeraError::Validation(message) if message.contains("no extractable text"))
}

/// Total characters of extracted text, used to decide whether OCR is worth a
/// call.
fn extracted_chars(pages: &[PageText]) -> usize {
    pages
        .iter()
        .map(|page| page.text.trim().chars().count())
        .sum()
}

fn document_title(path: &Path) -> String {
    let title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("document");
    truncate_chars(title, MAX_TITLE_CHARS)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn encode_vector(vector: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn now_string() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn is_hidden(entry: &std::fs::DirEntry, name: &str) -> bool {
    name.starts_with('.') || name.starts_with("~$") || windows_hidden(entry)
}

/// The Windows hidden attribute. Other platforms have no equivalent flag.
#[cfg(windows)]
fn windows_hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    let Ok(metadata) = entry.metadata() else {
        return false;
    };
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
fn windows_hidden(_entry: &std::fs::DirEntry) -> bool {
    false
}

// ── OCR & chunk quality diagnostics (0.75.4, Pillar 2) ──────────────────────

/// A page flagged as low-density (little extractable text — possibly a scanned
/// image page that OCR missed or only partially read).
pub const LOW_DENSITY_PAGE_CHARS: usize = 40;

/// Per-page quality telemetry for one indexed document.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct PageQuality {
    pub page: i64,
    /// Characters of extractable text on this page.
    pub char_count: i64,
    /// Chunks on this page.
    pub chunk_count: i64,
    /// True when the page has very little text — a likely scanned/image page.
    pub low_density: bool,
}

/// Quality report for one indexed document: per-page telemetry plus aggregate
/// coverage metrics used to flag scanned or poorly-OCR'd documents.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct DocumentQualityReport {
    pub document_id: String,
    pub title: String,
    pub status: String,
    pub total_pages: i64,
    pub total_chunks: i64,
    pub total_chars: i64,
    /// Average characters per page (over pages that have any chunk).
    pub avg_chars_per_page: f64,
    /// Pages with fewer than [`LOW_DENSITY_PAGE_CHARS`] characters.
    pub low_density_pages: i64,
    /// Ratio of low-density pages to total pages (0.0–1.0).
    pub low_density_ratio: f64,
    /// True when a third or more of the pages are low-density — the document
    /// is likely scanned and may need OCR re-indexing.
    pub likely_scanned: bool,
    pub pages: Vec<PageQuality>,
}

/// Compute the OCR & chunk quality report for one of the acting user's indexed
/// documents. UID-scoped: returns `NotFound` for another user's document.
pub fn document_quality_report(
    store: &Store,
    user_id: &str,
    document_id: &str,
) -> Result<DocumentQualityReport> {
    let connection = store.connection()?;
    let doc = connection
        .query_row(
            "SELECT id, title, status, pages FROM documents WHERE id = ?1 AND user_id = ?2",
            rusqlite::params![document_id, user_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| SeraError::NotFound(format!("document {document_id}")))?;

    let mut stmt = connection.prepare(
        "SELECT page, COUNT(*) AS chunk_count,
                SUM(LENGTH(text)) AS char_count
         FROM chunks WHERE document_id = ?1
         GROUP BY page ORDER BY page ASC",
    )?;
    let rows = stmt.query_map(rusqlite::params![document_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<i64>>(2)?.unwrap_or(0),
        ))
    })?;

    let mut pages = Vec::new();
    let mut total_chunks: i64 = 0;
    let mut total_chars: i64 = 0;
    let mut low_density_pages: i64 = 0;
    for row in rows {
        let (page, chunk_count, char_count) = row?;
        let low_density = char_count < LOW_DENSITY_PAGE_CHARS as i64;
        if low_density {
            low_density_pages += 1;
        }
        total_chunks += chunk_count;
        total_chars += char_count;
        pages.push(PageQuality {
            page,
            char_count,
            chunk_count,
            low_density,
        });
    }

    let total_pages = doc.3.unwrap_or(pages.len() as i64).max(pages.len() as i64);
    let pages_with_chunks = pages.len() as i64;
    let avg_chars_per_page = if pages_with_chunks > 0 {
        total_chars as f64 / pages_with_chunks as f64
    } else {
        0.0
    };
    let low_density_ratio = if total_pages > 0 {
        low_density_pages as f64 / total_pages as f64
    } else {
        0.0
    };

    Ok(DocumentQualityReport {
        document_id: doc.0,
        title: doc.1,
        status: doc.2,
        total_pages,
        total_chunks,
        total_chars,
        avg_chars_per_page,
        low_density_pages,
        low_density_ratio,
        likely_scanned: total_pages > 0 && low_density_ratio >= 0.34,
        pages,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use printpdf::{BuiltinFont, Mm, PdfDocument};
    use tempfile::tempdir;

    use super::*;
    use crate::embeddings::DeterministicTestEmbedder;
    use crate::retrieval::{Retriever, SqliteRetriever};

    fn make_pdf(pages: &[&str]) -> Vec<u8> {
        let (document, first_page, first_layer) =
            PdfDocument::new("SeraBot ingestion test", Mm(210.0), Mm(297.0), "Layer 1");
        let font = document
            .add_builtin_font(BuiltinFont::Helvetica)
            .expect("builtin font");
        document
            .get_page(first_page)
            .get_layer(first_layer)
            .use_text(pages[0], 12.0, Mm(20.0), Mm(260.0), &font);
        for text in &pages[1..] {
            let (page, layer) = document.add_page(Mm(210.0), Mm(297.0), "Layer 1");
            document.get_page(page).get_layer(layer).use_text(
                *text,
                12.0,
                Mm(20.0),
                Mm(260.0),
                &font,
            );
        }
        document.save_to_bytes().expect("PDF bytes")
    }

    fn make_blank_pdf() -> Vec<u8> {
        let (document, _, _) = PdfDocument::new("blank", Mm(210.0), Mm(297.0), "Layer 1");
        document.save_to_bytes().expect("blank PDF bytes")
    }

    fn mark_encrypted(pdf: Vec<u8>) -> Vec<u8> {
        let mut document = lopdf::Document::load_mem(&pdf).expect("generated PDF parses");
        let mut dictionary = lopdf::Dictionary::new();
        dictionary.set("Filter", lopdf::Object::Name(b"Standard".to_vec()));
        dictionary.set("V", lopdf::Object::Integer(1));
        dictionary.set("R", lopdf::Object::Integer(2));
        dictionary.set(
            "O",
            lopdf::Object::String(vec![0u8; 32], lopdf::StringFormat::Literal),
        );
        dictionary.set(
            "U",
            lopdf::Object::String(vec![0u8; 32], lopdf::StringFormat::Literal),
        );
        dictionary.set("P", lopdf::Object::Integer(-4));
        let encrypt_id = document.add_object(lopdf::Object::Dictionary(dictionary));
        document
            .trailer
            .set("Encrypt", lopdf::Object::Reference(encrypt_id));
        let mut output = Vec::new();
        document
            .save_to(&mut output)
            .expect("encrypted marker PDF bytes");
        output
    }

    fn test_config() -> DocumentsConfig {
        DocumentsConfig {
            max_bytes: 4 * 1024 * 1024,
            chunk_chars: 200,
            chunk_overlap: 20,
            ..DocumentsConfig::default()
        }
    }

    struct FailingEmbedder;

    #[async_trait::async_trait]
    impl Embedder for FailingEmbedder {
        async fn embed(&self, _texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Err(SeraError::External("synthetic embedding failure".into()))
        }

        fn dimension(&self) -> usize {
            384
        }

        fn model_id(&self) -> &str {
            "test-failing"
        }
    }

    fn vector_count(store: &Store) -> i64 {
        store
            .connection()
            .expect("connection")
            .query_row("SELECT COUNT(*) FROM chunk_vectors", [], |row| row.get(0))
            .expect("vector count")
    }

    #[tokio::test]
    async fn ingests_digital_pdf_with_pages_and_deduplicates_by_sha() {
        let directory = tempdir().expect("tempdir");
        let path = directory.path().join("sample.pdf");
        std::fs::write(
            &path,
            make_pdf(&["alpha project brief", "omega closing notes"]),
        )
        .expect("write PDF");

        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let embedder = DeterministicTestEmbedder::new(384);

        let first = ingest_file(&store, &admin, &embedder, &path, &test_config(), None)
            .await
            .expect("first ingestion");
        assert!(!first.duplicate);
        assert_eq!(first.pages, 2);
        assert_eq!(first.chunks, 2);
        assert_eq!(first.sha256.len(), 64);
        assert_eq!(vector_count(&store), 2);

        let second = ingest_file(&store, &admin, &embedder, &path, &test_config(), None)
            .await
            .expect("duplicate ingestion");
        assert!(second.duplicate);
        assert_eq!(second.document_id, first.document_id);
        assert_eq!(second.sha256, first.sha256);
        assert_eq!(second.pages, 2);
        assert_eq!(second.chunks, 2);
        // Deduplication must not re-embed.
        assert_eq!(vector_count(&store), 2);

        let connection = store.connection().expect("connection");
        let pages: Vec<i64> = {
            let mut statement = connection
                .prepare("SELECT page FROM chunks WHERE document_id = ?1 ORDER BY ordinal")
                .expect("prepare");
            statement
                .query_map(params![first.document_id], |row| row.get(0))
                .expect("query")
                .collect::<std::result::Result<_, _>>()
                .expect("pages")
        };
        assert_eq!(pages, vec![1, 2]);
    }

    #[tokio::test]
    async fn retrieval_returns_exact_page_provenance() {
        let directory = tempdir().expect("tempdir");
        let path = directory.path().join("evidence.pdf");
        std::fs::write(
            &path,
            make_pdf(&["alpha project brief", "omega closing notes"]),
        )
        .expect("write PDF");

        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let embedder = DeterministicTestEmbedder::new(384);
        let ingested = ingest_file(&store, &admin, &embedder, &path, &test_config(), None)
            .await
            .expect("ingestion");

        let retriever = SqliteRetriever::new(
            store.clone(),
            Arc::new(DeterministicTestEmbedder::new(384)),
            8,
        );
        let chunks = retriever
            .retrieve(&admin, "alpha", 4)
            .await
            .expect("retrieval");
        assert!(!chunks.is_empty());
        let hit = chunks
            .iter()
            .find(|chunk| chunk.text.contains("alpha"))
            .expect("alpha chunk");
        assert_eq!(hit.document_id, ingested.document_id);
        assert_eq!(hit.document_title, "evidence");
        assert_eq!(hit.page, 1);
        assert!(hit.score.is_finite());
        assert!(hit.score >= 0.0);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.page == 1 || chunk.page == 2)
        );
    }

    #[tokio::test]
    async fn rejects_scanned_malformed_encrypted_and_oversized_documents() {
        let directory = tempdir().expect("tempdir");
        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let embedder = DeterministicTestEmbedder::new(384);
        let config = test_config();

        let scanned = directory.path().join("scanned.pdf");
        std::fs::write(&scanned, make_blank_pdf()).expect("blank PDF");
        let error = ingest_file(&store, &admin, &embedder, &scanned, &config, None)
            .await
            .expect_err("scanned PDF rejected");
        assert!(error.to_string().contains("no extractable text"));

        let malformed = directory.path().join("malformed.pdf");
        std::fs::write(&malformed, b"%PDF-1.7\nthis is not a real PDF").expect("malformed PDF");
        assert!(
            ingest_file(&store, &admin, &embedder, &malformed, &config, None)
                .await
                .is_err()
        );

        let encrypted = directory.path().join("encrypted.pdf");
        std::fs::write(&encrypted, mark_encrypted(make_pdf(&["secret alpha text"])))
            .expect("encrypted PDF");
        let error = ingest_file(&store, &admin, &embedder, &encrypted, &config, None)
            .await
            .expect_err("encrypted PDF rejected");
        assert!(error.to_string().to_lowercase().contains("encrypted"));

        let oversized = directory.path().join("oversized.txt");
        std::fs::write(&oversized, "x".repeat(1024)).expect("oversized text");
        let mut small = config.clone();
        small.max_bytes = 64;
        assert!(
            ingest_file(&store, &admin, &embedder, &oversized, &small, None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn marks_document_failed_when_embedding_fails() {
        let directory = tempdir().expect("tempdir");
        let path = directory.path().join("failure.txt");
        std::fs::write(&path, "alpha content that cannot be embedded").expect("write");

        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let error = ingest_file(
            &store,
            &admin,
            &FailingEmbedder,
            &path,
            &test_config(),
            None,
        )
        .await
        .expect_err("embedding failure propagates");
        assert!(error.to_string().contains("synthetic embedding failure"));

        let connection = store.connection().expect("connection");
        let (status, stored_error): (String, Option<String>) = connection
            .query_row(
                "SELECT status, error FROM documents WHERE source_path LIKE '%failure.txt'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("failed document row");
        assert_eq!(status, "failed");
        assert!(
            stored_error
                .unwrap_or_default()
                .contains("synthetic embedding failure")
        );
    }

    #[test]
    fn chunker_stays_on_utf8_boundaries_and_respects_bounds() {
        let text = format!("{}{}{}", "é".repeat(17), "漢字かな".repeat(23), "🙂");
        let ranges = chunk_ranges(&text, 11, 3);
        assert!(!ranges.is_empty());
        assert_eq!(ranges.first().map(|range| range.0), Some(0));
        assert_eq!(ranges.last().map(|range| range.1), Some(text.len()));
        for (start, end) in ranges {
            assert!(text.is_char_boundary(start));
            assert!(text.is_char_boundary(end));
            assert!(end > start);
            assert!(text[start..end].chars().count() <= 11);
        }
    }

    #[tokio::test]
    async fn ingests_utf8_markdown_without_splitting_characters() {
        let directory = tempdir().expect("tempdir");
        let path = directory.path().join("notes.md");
        let content = format!("# Città\n\n{}", "perché 🙂 ".repeat(60));
        std::fs::write(&path, &content).expect("write markdown");

        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let embedder = DeterministicTestEmbedder::new(384);
        let config = DocumentsConfig {
            chunk_chars: 40,
            chunk_overlap: 7,
            ..DocumentsConfig::default()
        };
        let result = ingest_file(&store, &admin, &embedder, &path, &config, None)
            .await
            .expect("markdown ingestion");
        assert_eq!(result.pages, 1);
        assert!(result.chunks > 1);

        let connection = store.connection().expect("connection");
        let texts: Vec<String> = {
            let mut statement = connection
                .prepare("SELECT text FROM chunks WHERE document_id = ?1 ORDER BY ordinal")
                .expect("prepare");
            statement
                .query_map(params![result.document_id], |row| row.get(0))
                .expect("query")
                .collect::<std::result::Result<_, _>>()
                .expect("texts")
        };
        assert!(texts.iter().all(|text| text.chars().count() <= 40));
        assert!(texts.iter().any(|text| text.contains('🙂')));
    }

    #[tokio::test]
    async fn index_directory_is_one_level_and_skips_hidden_or_unsupported() {
        let directory = tempdir().expect("tempdir");
        std::fs::write(directory.path().join("one.txt"), "alpha one").expect("write");
        std::fs::write(directory.path().join("two.md"), "omega two").expect("write");
        std::fs::write(directory.path().join(".hidden.txt"), "hidden").expect("write");
        std::fs::write(directory.path().join("unknown.bin"), "a,b").expect("write");
        std::fs::create_dir(directory.path().join("nested")).expect("nested dir");
        std::fs::write(directory.path().join("nested").join("three.txt"), "nested")
            .expect("write nested");

        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let embedder = DeterministicTestEmbedder::new(384);
        let report = index_directory(
            &store,
            &admin,
            &embedder,
            directory.path(),
            &test_config(),
            None,
        )
        .await
        .expect("directory ingestion");
        assert_eq!(report.ingested.len(), 2);
        assert!(report.failures.is_empty());
        let count: i64 = store
            .connection()
            .expect("connection")
            .query_row("SELECT COUNT(*) FROM documents", [], |row| row.get(0))
            .expect("document count");
        assert_eq!(count, 2);
    }

    #[test]
    fn ocr_preserves_multipage_provenance() {
        let ocr_pages = vec![
            crate::ocr::OcrPage {
                index: 0,
                markdown: "Page one grant guidelines.".into(),
            },
            crate::ocr::OcrPage {
                index: 1,
                markdown: "   ".into(),
            },
            crate::ocr::OcrPage {
                index: 2,
                markdown: "Page three budget deadline.".into(),
            },
        ];
        let pages = ocr_pages_to_page_texts(ocr_pages).expect("valid OCR pages");
        assert_eq!(pages.len(), 3);
        let chunks = plan_chunks(pages, 100, 10);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].page, 1);
        assert_eq!(chunks[1].page, 3);
    }

    #[tokio::test]
    async fn indexing_status_is_not_treated_as_ready_duplicate_and_rejects_empty() {
        let directory = tempdir().expect("tempdir");
        let empty_path = directory.path().join("empty.txt");
        std::fs::write(&empty_path, b"").expect("write empty");

        let store = Store::open_in_memory(384).expect("store");
        let admin = store.admin_user_id().unwrap();
        let embedder = DeterministicTestEmbedder::new(384);

        let err = ingest_file(&store, &admin, &embedder, &empty_path, &test_config(), None)
            .await
            .expect_err("0-byte file must be rejected");
        assert!(err.to_string().contains("empty"), "{err}");

        let path = directory.path().join("in_flight.txt");
        let body = b"Concurrent indexing check content.";
        std::fs::write(&path, body).expect("write");
        let sha = crate::util::sha256_hex(body);
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO documents(id, source_path, sha256, title, mime, pages, status, error, created_at, updated_at, user_id)
                 VALUES ('doc-inflight', 'in_flight.txt', ?1, 'in_flight', 'text/plain', 1, 'indexing', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', ?2)",
                params![sha, admin],
            )
            .unwrap();

        let err = ingest_file(&store, &admin, &embedder, &path, &test_config(), None)
            .await
            .expect_err("indexing document must not return ready duplicate");
        assert!(err.to_string().contains("currently being indexed"), "{err}");
    }

    #[test]
    fn chunk_ranges_prefers_word_boundaries_and_respects_utf8() {
        let text = "alpha bravo charlie delta echo foxtrot";
        let ranges = chunk_ranges(text, 16, 4);
        assert!(ranges.len() >= 2);
        let first = &text[ranges[0].0..ranges[0].1];
        assert_eq!(first, "alpha bravo");
        assert!(
            ranges
                .iter()
                .all(|(s, e)| text[*s..*e].chars().count() <= 16)
        );
        assert_eq!(ranges.last().map(|(_, e)| *e), Some(text.len()));
    }

    #[test]
    fn cleans_crlf_control_chars_and_caps_total_index_chars() {
        assert_eq!(
            clean_extracted_text("a\r\nb\rc\x00\x07\td\n"),
            "a\nb\nc\td\n"
        );

        let mut pages = vec![
            PageText {
                page: 1,
                text: "abcdef".into(),
            },
            PageText {
                page: 2,
                text: "ghijkl".into(),
            },
        ];
        cap_pages_text(&mut pages, 9);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].text, "abcdef");
        assert_eq!(pages[1].text, "ghi");
    }

    #[test]
    fn extract_pdf_images_reads_embedded_jpeg_from_scanned_pdf() {
        use lopdf::{Dictionary, Document, Object, Stream};

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
        let mut img_dict = Dictionary::new();
        img_dict.set("Type", Object::Name(b"XObject".to_vec()));
        img_dict.set("Subtype", Object::Name(b"Image".to_vec()));
        img_dict.set("Width", 1);
        img_dict.set("Height", 1);
        img_dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
        let img_id = doc.add_object(Stream::new(img_dict, fake_jpeg.clone()));

        let mut xobjects = Dictionary::new();
        xobjects.set("Im0", img_id);
        let mut resources = Dictionary::new();
        resources.set("XObject", xobjects);
        let resources_id = doc.add_object(resources);

        let mut page = Dictionary::new();
        page.set("Type", Object::Name(b"Page".to_vec()));
        page.set("Parent", pages_id);
        page.set("Resources", resources_id);
        let page_id = doc.add_object(page);

        let mut pages = Dictionary::new();
        pages.set("Type", Object::Name(b"Pages".to_vec()));
        pages.set("Kids", vec![page_id.into()]);
        pages.set("Count", 1);
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(catalog);
        doc.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();

        let extracted = extract_pdf_images(&bytes, 4, 1024 * 1024);
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0].0, "image/jpeg");
        assert_eq!(extracted[0].1, fake_jpeg);
    }

    fn build_raw_pdf_with_pages(page_specs: Vec<(Vec<u8>, Option<Vec<u8>>)>) -> Vec<u8> {
        use lopdf::{Dictionary, Document, Object, Stream};

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut kids = Vec::new();
        let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

        for (content_bytes, maybe_img) in page_specs {
            let content_id = doc.add_object(Stream::new(Dictionary::new(), content_bytes));
            let mut page = Dictionary::new();
            page.set("Type", Object::Name(b"Page".to_vec()));
            page.set("Parent", pages_id);
            page.set("Contents", content_id);

            if let Some(img_bytes) = maybe_img {
                let mut img_dict = Dictionary::new();
                img_dict.set("Type", Object::Name(b"XObject".to_vec()));
                img_dict.set("Subtype", Object::Name(b"Image".to_vec()));
                img_dict.set("Width", 1);
                img_dict.set("Height", 1);
                img_dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
                let img_id = doc.add_object(Stream::new(img_dict, img_bytes));
                let mut xobjects = Dictionary::new();
                xobjects.set("Im0", img_id);
                let mut resources = Dictionary::new();
                resources.set("XObject", xobjects);
                let resources_id = doc.add_object(resources);
                page.set("Resources", resources_id);
            } else {
                let _ = &fake_jpeg;
            }
            let page_id = doc.add_object(page);
            kids.push(page_id.into());
        }

        let mut pages = Dictionary::new();
        pages.set("Type", Object::Name(b"Pages".to_vec()));
        pages.set("Kids", kids.clone());
        pages.set("Count", kids.len() as i64);
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(catalog);
        doc.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn extract_pdf_page_literals_handles_operators_utf16be_and_winansi() {
        let mut content = Vec::new();
        content.extend_from_slice(b"BT /F1 12 Tf ");
        // Tj with UTF-16BE BOM (\xFE\xFF) for "Hi"
        content.extend_from_slice(b"(\xFE\xFF\x00H\x00i) Tj ");
        // TJ with kerning space and WinAnsi euro (0x80)
        content.extend_from_slice(b"[(there) -150 (\x8010)] TJ ");
        // ' operator
        content.extend_from_slice(b"(next\\007line) ' ");
        // " operator
        content.extend_from_slice(b"0 0 (quoted) \" ET");

        let pdf = build_raw_pdf_with_pages(vec![(content, None)]);
        let doc = lopdf::Document::load_mem(&pdf).unwrap();
        let page_id = *doc.get_pages().values().next().unwrap();
        let extracted = extract_pdf_page_literals(&doc, page_id);
        assert!(extracted.contains("Hi"), "{extracted}");
        assert!(extracted.contains("there \u{20AC}10"), "{extracted}");
        assert!(extracted.contains("nextline"), "{extracted}");
        assert!(extracted.contains("quoted"), "{extracted}");
        assert!(!extracted.contains('\x07'));
    }

    #[test]
    fn extract_pdf_pages_bounded_falls_back_per_page_and_allows_empty_pages() {
        // Page 1 has no /Font resource so lopdf::extract_text fails/returns empty,
        // but content stream has literal text; Page 2 is completely empty.
        let p1 = b"BT (Fallback page one has enough text to read) Tj ET".to_vec();
        let p2 = Vec::new();
        let pdf = build_raw_pdf_with_pages(vec![(p1, None), (p2, None)]);

        let (pages, more) =
            extract_pdf_pages_bounded(&pdf, 10, |_| false).expect("partial text ok");
        assert!(!more);
        assert_eq!(pages.len(), 2);
        assert!(pages[0].text.contains("Fallback page one"));
        assert!(pages[1].text.is_empty());
    }

    #[test]
    fn extract_pdf_page_range_and_deduplicate_headers() {
        let header = "ACME Corporation Confidential Internal Engineering Report";
        let p1 = format!("{header}\n1234\nAlpha body content with plenty of unique details.");
        let p2 = format!("{header}\n5678\nBeta body content with different details here.");
        let p3 = format!("{header}\n9012\nGamma body content with final summary details.");
        let p4 = format!("{header}\n3456\nDelta body content on the fourth page of the doc.");
        let p5 = ""; // empty page

        let pdf = build_raw_pdf_with_pages(vec![
            (format!("BT ({p1}) Tj ET").into_bytes(), None),
            (format!("BT ({p2}) Tj ET").into_bytes(), None),
            (format!("BT ({p3}) Tj ET").into_bytes(), None),
            (format!("BT ({p4}) Tj ET").into_bytes(), None),
            (p5.as_bytes().to_vec(), None),
        ]);

        let result = extract_pdf_page_range(&pdf, 1, Some(5), 10_000, true).expect("range");
        assert_eq!(result.total_pages, 5);
        assert_eq!(result.pages.len(), 5);
        assert_eq!(result.empty_pages, vec![5]);
        assert_eq!(result.repeated_lines, vec![header.to_string()]);
        assert!(!result.truncated);
        assert!(!result.pages[0].1.contains(header));
        assert!(result.pages[0].1.contains("Alpha body content"));
        assert!(result.pages[0].1.contains("1234"));

        // Test max_chars truncation and subrange
        let sub = extract_pdf_page_range(&pdf, 2, Some(3), 25, false).expect("subrange");
        assert_eq!(sub.pages.len(), 1);
        assert_eq!(sub.pages[0].0, 2);
        assert!(sub.truncated);
    }

    #[test]
    fn merge_ocr_pages_preserves_digital_and_fills_scanned() {
        let existing = vec![
            PageText {
                page: 1,
                text: "Cover page with plenty of digital text already extracted.".into(),
            },
            PageText {
                page: 2,
                text: "   ".into(),
            },
            PageText {
                page: 3,
                text: "tiny".into(),
            },
        ];
        let ocr = vec![
            crate::ocr::OcrPage {
                index: 0,
                markdown: "OCR cover text that should not overwrite digital".into(),
            },
            crate::ocr::OcrPage {
                index: 1,
                markdown: "OCR scanned page two content".into(),
            },
            crate::ocr::OcrPage {
                index: 2,
                markdown: "OCR scanned page three content".into(),
            },
        ];
        let merged = merge_ocr_pages(existing, ocr).expect("merged");
        assert_eq!(merged.len(), 3);
        assert_eq!(
            merged[0].text,
            "Cover page with plenty of digital text already extracted."
        );
        assert_eq!(merged[1].text, "OCR scanned page two content");
        assert_eq!(merged[2].text, "OCR scanned page three content");
    }

    #[test]
    fn extract_pdf_images_for_empty_pages_skips_digital_pages() {
        let fake_jpeg_1 = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
        let fake_jpeg_2 = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x11, b'J', b'F', b'I', b'F'];
        let digital = b"BT (This page has plenty of digital text so skip its image) Tj ET".to_vec();
        let scanned = Vec::new();
        let pdf = build_raw_pdf_with_pages(vec![
            (digital, Some(fake_jpeg_1)),
            (scanned, Some(fake_jpeg_2.clone())),
        ]);

        let images = extract_pdf_images_for_empty_pages(&pdf, 4, 1024 * 1024);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].0, 2);
        assert_eq!(images[0].1, "image/jpeg");
        assert_eq!(images[0].2, fake_jpeg_2);
    }

    #[cfg(feature = "pptx")]
    #[tokio::test]
    async fn pptx_ingestion_indexes_slides_and_tables() {
        use deckcraft_model::table::{Cell, Row};
        use deckcraft_model::text::TextBody;
        use deckcraft_model::{LayoutType, Shape, ShapeId, ShapeKind, Table, Xfrm, defaults};

        let dir = tempdir().unwrap();
        let store = Store::open(dir.path().join("serabot.db"), 384, 5_000).unwrap();
        let owner = crate::store::ADMIN_USER_ID;
        let embedder = DeterministicTestEmbedder::new(384);
        let config = test_config();

        let mut pres = defaults::new_presentation(None);
        let first_id = pres.slides[0].id;
        if let Some(title) = pres.slide_mut(first_id).unwrap().shapes.first_mut() {
            title.text = Some(TextBody::from_text("Milan Commercial Expansion Strategy"));
        }
        let blank = defaults::layout_of_kind(&pres, LayoutType::Blank).unwrap();
        let mut slide2 = defaults::new_slide(&mut pres, blank).unwrap();
        let mut tbl_shape = Shape {
            id: ShapeId(pres.alloc_id().unwrap()),
            name: "Metrics".into(),
            xfrm: Some(Xfrm::new(40.0, 40.0, 300.0, 120.0)),
            ..Default::default()
        };
        tbl_shape.kind = ShapeKind::Table(Table {
            cols: vec![120.0, 120.0],
            rows: vec![Row {
                height: 30.0,
                cells: vec![Cell::new("Target Launch"), Cell::new("December 2026")],
            }],
            ..Default::default()
        });
        slide2.shapes.push(tbl_shape);
        pres.slides.push(Arc::new(slide2));

        let deck_path = dir.path().join("italy-cfc.pptx");
        std::fs::write(&deck_path, deckcraft_pptx::export(&pres).unwrap()).unwrap();
        assert_eq!(
            indexable_files(dir.path()).unwrap(),
            vec![deck_path.clone()]
        );

        let ingested = ingest_file(&store, owner, &embedder, &deck_path, &config, None)
            .await
            .expect("ingest pptx");
        assert_eq!(ingested.pages, 2);
        assert!(ingested.chunks >= 2);

        let retriever = SqliteRetriever::new(store.clone(), Arc::new(embedder), 8);
        let hits = retriever.retrieve(owner, "December 2026", 4).await.unwrap();
        assert!(!hits.is_empty());
        assert!(hits.iter().any(|h| h.text.contains("December 2026")));
    }

    #[tokio::test]
    async fn csv_is_indexed_with_clean_rows_and_searchable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("serabot.db"), 384, 5_000).unwrap();
        let owner = crate::store::ADMIN_USER_ID;
        let embedder = DeterministicTestEmbedder::new(384);
        let config = test_config();

        let csv_path = dir.path().join("budget.csv");
        std::fs::write(
            &csv_path,
            "City,Category,Amount\n\"Milan, IT\",Logistics,12500\nRome,Marketing,4800\n",
        )
        .unwrap();
        assert_eq!(DocumentKind::from_path(&csv_path), Some(DocumentKind::Csv));

        let ingested = ingest_file(&store, owner, &embedder, &csv_path, &config, None)
            .await
            .expect("ingest csv");
        assert_eq!(ingested.pages, 1);
        assert!(ingested.chunks >= 1);

        let retriever = SqliteRetriever::new(store, Arc::new(embedder), 8);
        let hits = retriever
            .retrieve(owner, "Logistics 12500", 4)
            .await
            .unwrap();
        assert!(!hits.is_empty());
        assert!(hits.iter().any(|h| h.text.contains("City: Milan, IT")));
    }

    #[tokio::test]
    async fn xlsx_emits_per_sheet_pages_when_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("serabot.db"), 384, 5_000).unwrap();
        let owner = crate::store::ADMIN_USER_ID;
        let embedder = DeterministicTestEmbedder::new(384);
        let config = test_config();

        let spec = crate::workbooks::WorkbookSpec {
            title: "Multi Sheet".into(),
            language: None,
            sheets: vec![
                crate::workbooks::SheetSpec {
                    name: "Summary".into(),
                    header: vec![],
                    rows: vec![vec![crate::workbooks::CellValue::Text("Q1 Total".into())]],
                },
                crate::workbooks::SheetSpec {
                    name: "Details".into(),
                    header: vec![],
                    rows: vec![vec![crate::workbooks::CellValue::Text("Line Item".into())]],
                },
            ],
        };
        let bytes = crate::workbooks::build(&spec).unwrap();
        let xlsx_path = dir.path().join("multi.xlsx");
        std::fs::write(&xlsx_path, bytes).unwrap();

        let ingested = ingest_file(&store, owner, &embedder, &xlsx_path, &config, None)
            .await
            .expect("ingest xlsx");
        assert_eq!(ingested.pages, 2);
    }

    #[cfg(feature = "docx")]
    #[tokio::test]
    async fn docx_emits_per_section_pages_when_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("serabot.db"), 384, 5_000).unwrap();
        let owner = crate::store::ADMIN_USER_ID;
        let embedder = DeterministicTestEmbedder::new(384);
        let config = test_config();

        let spec = crate::docx_ops::DocxSpec {
            title: "Sectioned Doc".into(),
            subtitle: None,
            language: None,
            blocks: vec![
                crate::docx_ops::DocxBlockSpec {
                    kind: "heading".into(),
                    level: Some(1),
                    text: Some("Overview".into()),
                    items: vec![],
                    header: vec![],
                    rows: vec![],
                },
                crate::docx_ops::DocxBlockSpec {
                    kind: "paragraph".into(),
                    level: None,
                    text: Some("First section body.".into()),
                    items: vec![],
                    header: vec![],
                    rows: vec![],
                },
                crate::docx_ops::DocxBlockSpec {
                    kind: "heading".into(),
                    level: Some(1),
                    text: Some("Appendix".into()),
                    items: vec![],
                    header: vec![],
                    rows: vec![],
                },
                crate::docx_ops::DocxBlockSpec {
                    kind: "paragraph".into(),
                    level: None,
                    text: Some("Second section body.".into()),
                    items: vec![],
                    header: vec![],
                    rows: vec![],
                },
            ],
        };
        let bytes = crate::docx_ops::build(&spec).unwrap();
        let docx_path = dir.path().join("sections.docx");
        std::fs::write(&docx_path, bytes).unwrap();

        let ingested = ingest_file(&store, owner, &embedder, &docx_path, &config, None)
            .await
            .expect("ingest docx");
        assert!(
            ingested.pages >= 2,
            "expected >=2 pages, got {}",
            ingested.pages
        );
    }
}
