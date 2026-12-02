//! Bounded PPTX round trip: import an owner-supplied package, inspect it, edit
//! it, and export it again.
//!
//! The split with [`crate::deck_pptx`] is deliberate:
//!
//! - `deck_build` renders a *generated* deck from a validated `DeckSpec`. That
//!   package stays text-only — no media, links, notes, or embedded files.
//! - This module reads a package the *owner* supplied. Its images and media are
//!   the owner's content, not model output, so an edit round trip keeps them.
//!   Hyperlinks and external relationships are dropped on export.
//!
//! Every entry point takes an artifact hash or an inbox-relative path resolved
//! by [`crate::maker::ArtifactStore::ingest_inbox_file`]; a model never names an
//! arbitrary filesystem path. Packages are bounded before they are parsed: 32
//! MiB, 500 slides, 4096 zip parts, 128 MiB uncompressed, and 20 000 shapes. A
//! password-protected package and any package carrying a VBA project are
//! rejected outright instead of being sanitised.
//!
//! Text the model writes into an edit is bounded here and scanned by the
//! runtime against the blocklist before the next model round, exactly as for
//! every other tool argument.

use std::collections::{BTreeSet, HashSet};
use std::io::{Cursor, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use deckcraft_model::text::{Paragraph, Run, TextBody};
use deckcraft_model::{Fill, Presentation, Shape, ShapeId, ShapeKind, Slide, SlideId, walk};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zip::ZipArchive;

use crate::domain::Language;
use crate::error::{Result, SeraError};
use crate::gateway::{Tool, ToolContext, ToolOutput, ToolSpec};
use crate::maker::{ArtifactMeta, ArtifactStore, StoredArtifact};
use crate::store::Store;
use crate::util::truncate_chars;

/// Hard ceiling for one input package.
pub const MAX_PPTX_BYTES: usize = 32 * 1024 * 1024;
/// Hard ceiling for the slide count of one package.
pub const MAX_SLIDES: usize = 500;
/// Hard ceiling for the number of zip parts in one package.
pub const MAX_ZIP_PARTS: usize = 4096;
/// Hard ceiling for the total uncompressed size, so a small package cannot
/// expand into an unbounded parse.
pub const MAX_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
/// Hard ceiling for shapes across the whole deck. Every walk afterwards is
/// bounded by this count.
pub const MAX_SHAPES: usize = 20_000;
/// Hard ceiling for one replacement string.
pub const MAX_TEXT_CHARS: usize = 4_000;
/// Hard ceiling for the number of text operations in one edit.
pub const MAX_EDIT_OPS: usize = 200;
/// A single XML part larger than this is refused while checking an export.
const MAX_XML_PART_BYTES: u64 = 8 * 1024 * 1024;
/// Titles are reported truncated; a slide's title is a label, not content.
const MAX_TITLE_CHARS: usize = 200;
/// Shape trees nest this deep before the walk stops (the model uses the same).
const MAX_SHAPE_DEPTH: usize = 64;
/// Shapes listed per slide by `pptx_inspect`. `shapes` still reports the full
/// count, and `set_text` still accepts any index in `1..=shapes`; the cap only
/// bounds the listing.
const MAX_LISTED_SHAPES: usize = 100;
/// Slides listed by `pptx_inspect`. `slide_count` still reports the full count.
const MAX_LISTED_SLIDES: usize = 200;
/// Shape text previews are capped; `chars` reports the full count.
const MAX_PREVIEW_CHARS: usize = 200;

/// Slide range cap for one `pptx_read` call.
const MAX_READ_SLIDES: usize = 20;
/// Default and ceiling character budgets for `pptx_read`.
const DEFAULT_READ_CHARS: usize = 16_000;
const MAX_READ_CHARS: usize = 32_000;
/// Minimum raster image size (bytes) preferred when sampling slide images,
/// so small UI icons/bullets do not crowd out slide screenshots or photos.
const MIN_SUBSTANTIAL_IMAGE_BYTES: usize = 2_048;

fn invalid(message: impl Into<String>) -> SeraError {
    SeraError::Validation(message.into())
}

// ---------------------------------------------------------------------------
// Package preflight and parsing
// ---------------------------------------------------------------------------

/// `ppt/slides/slideN.xml`, the only part that counts as a slide.
fn is_slide_part(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("ppt/slides/") else {
        return false;
    };
    let Some(stem) = rest.strip_suffix(".xml") else {
        return false;
    };
    !stem.is_empty() && !stem.contains('/') && stem.starts_with("slide")
}

/// Whether `[Content_Types].xml` declares a macro-enabled presentation.
fn declares_macros<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Result<bool> {
    let Ok(mut entry) = archive.by_name("[Content_Types].xml") else {
        return Ok(false);
    };
    if entry.size() > MAX_XML_PART_BYTES {
        return Err(invalid("[Content_Types].xml is too large"));
    }
    let mut xml = String::new();
    entry
        .read_to_string(&mut xml)
        .map_err(|error| invalid(format!("cannot read [Content_Types].xml: {error}")))?;
    Ok(xml.to_ascii_lowercase().contains("macroenabled"))
}

/// Bounded structural checks that run before the package is parsed.
///
/// Rejects oversized input, encrypted packages, macro-enabled packages, zip
/// bombs, path-traversal part names, and too many slides or parts.
fn preflight(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Err(invalid("PPTX input is empty"));
    }
    if bytes.len() > MAX_PPTX_BYTES {
        return Err(invalid(format!(
            "PPTX input is {} bytes; the limit is {MAX_PPTX_BYTES} bytes (32 MiB)",
            bytes.len()
        )));
    }
    if deckcraft_pptx::is_encrypted(bytes) {
        return Err(invalid(
            "PPTX is password-protected; decrypt it before importing it",
        ));
    }
    if !deckcraft_pptx::sniff(bytes) {
        return Err(invalid("not an OOXML presentation package"));
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| invalid(format!("malformed PPTX package: {error}")))?;
    let parts = archive.len();
    if parts > MAX_ZIP_PARTS {
        return Err(invalid(format!(
            "package has {parts} parts; the limit is {MAX_ZIP_PARTS}"
        )));
    }
    let mut slides = 0usize;
    let mut uncompressed = 0u64;
    for index in 0..parts {
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| invalid(format!("malformed PPTX part {index}: {error}")))?;
        let name = entry.name().to_ascii_lowercase();
        if name.contains("..") || name.starts_with('/') || name.contains('\\') {
            return Err(invalid(format!(
                "package part {name:?} is not a valid part name"
            )));
        }
        if name.ends_with("vbaproject.bin") {
            return Err(invalid(
                "PPTX contains a VBA project; macro-enabled presentations are rejected",
            ));
        }
        uncompressed = uncompressed.saturating_add(entry.size());
        if uncompressed > MAX_UNCOMPRESSED_BYTES {
            return Err(invalid(format!(
                "package expands to more than {MAX_UNCOMPRESSED_BYTES} bytes"
            )));
        }
        if is_slide_part(&name) {
            slides += 1;
        }
    }
    if slides == 0 {
        return Err(invalid("PPTX has no slides"));
    }
    if slides > MAX_SLIDES {
        return Err(invalid(format!(
            "PPTX has {slides} slides; the limit is {MAX_SLIDES}"
        )));
    }
    if declares_macros(&mut archive)? {
        return Err(invalid(
            "PPTX declares a macro-enabled content type; macro-enabled presentations are rejected",
        ));
    }
    Ok(())
}

/// Parse a preflighted package into the document model.
fn parse(bytes: &[u8]) -> Result<Presentation> {
    let presentation = catch_unwind(AssertUnwindSafe(|| deckcraft_pptx::import(bytes)))
        .map_err(|_| invalid("malformed PPTX: the importer aborted"))?
        .map_err(|error| invalid(format!("cannot read PPTX: {error}")))?;
    if presentation.slides.is_empty() {
        return Err(invalid("PPTX has no slides"));
    }
    if presentation.slides.len() > MAX_SLIDES {
        return Err(invalid(format!(
            "PPTX has {} slides; the limit is {MAX_SLIDES}",
            presentation.slides.len()
        )));
    }
    let problems = presentation.validate();
    if !problems.is_empty() {
        return Err(invalid(format!(
            "PPTX is inconsistent: {}",
            problems.join("; ")
        )));
    }
    Ok(presentation)
}

fn count_shapes(presentation: &Presentation) -> usize {
    let mut total = 0usize;
    for slide in &presentation.slides {
        walk(&slide.shapes, &mut |_, _| total += 1);
    }
    total
}

/// Preflight, parse, and bound the shape count. Every later walk is bounded by
/// [`MAX_SHAPES`].
fn open(bytes: &[u8]) -> Result<Presentation> {
    preflight(bytes)?;
    let presentation = parse(bytes)?;
    let shapes = count_shapes(&presentation);
    if shapes > MAX_SHAPES {
        return Err(invalid(format!(
            "PPTX has {shapes} shapes; the limit is {MAX_SHAPES}"
        )));
    }
    Ok(presentation)
}

// ---------------------------------------------------------------------------
// Inspection
// ---------------------------------------------------------------------------

/// What a listed shape is, from the point of view of `set_text`.
///
/// [`PptxShapeKind::Text`] is exactly the set `set_text` can address: an
/// autoshape or a text box. A table is listed, but its cells are not editable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PptxShapeKind {
    Text,
    Picture,
    Table,
    Group,
    Other,
}

impl std::fmt::Display for PptxShapeKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Text => "text",
            Self::Picture => "picture",
            Self::Table => "table",
            Self::Group => "group",
            Self::Other => "other",
        };
        formatter.write_str(label)
    }
}

/// One shape on a slide, addressed exactly the way `set_text` addresses it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxShapeInfo {
    /// 1-based depth-first index; pass this value as `set_text.shape`.
    pub index: usize,
    pub kind: PptxShapeKind,
    /// Text preview, at most 200 characters.
    pub text: String,
    /// Full character count of the shape's text; 0 when it has none.
    pub chars: usize,
    /// True when the shape is a picture or is filled with one.
    pub has_image: bool,
}

/// One slide as reported by [`inspect`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxSlideInfo {
    /// 1-based slide number.
    pub slide: usize,
    /// The title placeholder's text, or the first non-empty text line when the
    /// slide has no title placeholder. Truncated to 200 characters.
    pub title: String,
    /// Characters of slide text (shapes and table cells); notes are excluded.
    pub text_chars: usize,
    /// The full shape count. `shape_list` is capped, this is not.
    pub shapes: usize,
    pub pictures: usize,
    pub has_notes: bool,
    pub has_links: bool,
    /// The shapes on this slide in the order `set_text` addresses them, capped
    /// at 100 entries. `set_text` accepts any index in `1..=shapes`.
    pub shape_list: Vec<PptxShapeInfo>,
    /// True when `shape_list` was capped.
    pub truncated: bool,
}

/// Bounded structural summary of a package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxInfo {
    pub slide_count: usize,
    pub slides: Vec<PptxSlideInfo>,
    pub text_chars: usize,
    pub shapes: usize,
    /// Embedded media parts that will be written back on export.
    pub media_parts: usize,
    /// Media items that are only an external link; export drops them.
    pub linked_media: usize,
    pub has_notes: bool,
    pub has_links: bool,
    /// True when the slide list or any per-slide shape list was capped. The
    /// counts above are always complete.
    pub truncated: bool,
}

/// The addressing `set_text` accepts: 1-based depth-first order over the
/// slide's shape tree.
///
/// `inspect` lists shapes through this same function, so a listed index is by
/// construction the index an edit takes. There is no second traversal to drift.
fn ordered_shapes(slide: &Slide) -> Vec<&Shape> {
    let mut shapes = Vec::new();
    walk(&slide.shapes, &mut |shape, _| shapes.push(shape));
    shapes
}

fn shape_kind(shape: &Shape) -> PptxShapeKind {
    match &shape.kind {
        ShapeKind::Shape => PptxShapeKind::Text,
        ShapeKind::Picture { .. } => PptxShapeKind::Picture,
        ShapeKind::Table(_) => PptxShapeKind::Table,
        ShapeKind::Group { .. } => PptxShapeKind::Group,
        _ => PptxShapeKind::Other,
    }
}

fn carries_image(shape: &Shape) -> bool {
    matches!(&shape.kind, ShapeKind::Picture { .. })
        || matches!(&shape.fill, Some(Fill::Picture(_)))
}

/// A one-line, control-character-free preview of a shape's text.
fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&flat, MAX_PREVIEW_CHARS)
}

fn shape_info(index: usize, shape: &Shape) -> PptxShapeInfo {
    PptxShapeInfo {
        index,
        kind: shape_kind(shape),
        text: shape
            .text
            .as_ref()
            .map(TextBody::text)
            .map(|text| preview(&text))
            .unwrap_or_default(),
        chars: shape.text.as_ref().map(TextBody::char_len).unwrap_or(0),
        has_image: carries_image(shape),
    }
}

struct SlideFacts {
    text_chars: usize,
    shapes: usize,
    pictures: usize,
    links: usize,
}

fn body_links(body: &TextBody) -> usize {
    body.paragraphs
        .iter()
        .flat_map(|paragraph| paragraph.runs.iter())
        .filter(|run| run.props.link.is_some() || run.props.hover.is_some())
        .count()
}

fn slide_facts(shapes: &[&Shape]) -> SlideFacts {
    let mut facts = SlideFacts {
        text_chars: 0,
        shapes: shapes.len(),
        pictures: 0,
        links: 0,
    };
    for shape in shapes {
        if matches!(&shape.kind, ShapeKind::Picture { .. }) {
            facts.pictures += 1;
        }
        if shape.click.is_some() || shape.hover.is_some() {
            facts.links += 1;
        }
        if let Some(body) = &shape.text {
            facts.text_chars += body.char_len();
            facts.links += body_links(body);
        }
        if let ShapeKind::Table(table) = &shape.kind {
            for row in &table.rows {
                for cell in &row.cells {
                    facts.text_chars += cell.text.char_len();
                    facts.links += body_links(&cell.text);
                }
            }
        }
    }
    facts
}

/// A slide's label: its title placeholder, else the first non-empty text line.
fn slide_title(slide: &Slide) -> String {
    let clean = |value: &str| -> String {
        let text: String = value.chars().filter(|c| !c.is_control()).collect();
        truncate_chars(text.trim(), MAX_TITLE_CHARS)
    };
    let title = clean(&slide.title());
    if !title.is_empty() {
        return title;
    }
    let mut found = String::new();
    walk(&slide.shapes, &mut |shape, _| {
        if !found.is_empty() {
            return;
        }
        if let Some(body) = &shape.text {
            let text = body.text();
            if let Some(line) = text.lines().find(|line| !line.trim().is_empty()) {
                found = clean(line);
            }
        }
    });
    found
}

fn inspect(presentation: &Presentation) -> PptxInfo {
    let mut info = PptxInfo {
        slide_count: presentation.slides.len(),
        slides: Vec::with_capacity(presentation.slides.len().min(MAX_LISTED_SLIDES)),
        text_chars: 0,
        shapes: 0,
        media_parts: 0,
        linked_media: 0,
        has_notes: false,
        has_links: false,
        truncated: false,
    };
    for (index, slide) in presentation.slides.iter().enumerate() {
        let ordered = ordered_shapes(slide);
        let facts = slide_facts(&ordered);
        let has_notes = !slide.notes.is_empty();
        let has_links = facts.links > 0;
        info.text_chars += facts.text_chars;
        info.shapes += facts.shapes;
        info.has_notes |= has_notes;
        info.has_links |= has_links;
        if index >= MAX_LISTED_SLIDES {
            info.truncated = true;
            continue;
        }
        let listed = ordered.len().min(MAX_LISTED_SHAPES);
        let shape_list = ordered
            .iter()
            .take(listed)
            .enumerate()
            .map(|(position, shape)| shape_info(position + 1, shape))
            .collect();
        let truncated = ordered.len() > listed;
        info.truncated |= truncated;
        info.slides.push(PptxSlideInfo {
            slide: index + 1,
            title: slide_title(slide),
            text_chars: facts.text_chars,
            shapes: ordered.len(),
            pictures: facts.pictures,
            has_notes,
            has_links,
            shape_list,
            truncated,
        });
    }
    for media in &presentation.media {
        if media.link.is_some() {
            info.linked_media += 1;
        } else if !media.data.is_empty() {
            info.media_parts += 1;
        }
    }
    info.has_links |= info.linked_media > 0;
    info
}

/// Preflight, parse, and summarise a package.
fn summarize(bytes: &[u8]) -> Result<PptxInfo> {
    let presentation = open(bytes)?;
    Ok(inspect(&presentation))
}

/// Extract text from shapes AND table cells on a single parsed slide.
fn slide_body_text(slide: &Slide) -> String {
    let mut parts: Vec<String> = Vec::new();
    walk(&slide.shapes, &mut |shape, _| {
        if let Some(body) = &shape.text {
            let text = body.text();
            if !text.trim().is_empty() {
                parts.push(text.trim().to_owned());
            }
        }
        if let ShapeKind::Table(table) = &shape.kind {
            for row in &table.rows {
                let cells: Vec<String> = row
                    .cells
                    .iter()
                    .map(|cell| cell.text.text().trim().to_owned())
                    .filter(|cell| !cell.is_empty())
                    .collect();
                if !cells.is_empty() {
                    parts.push(cells.join(" | "));
                }
            }
        }
    });
    parts.join("\n")
}

/// Strip control characters other than newline/tab from extracted slide text.
fn sanitize_slide_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// Decode standard XML entities (named and numeric) inside extracted text runs.
fn unescape_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&i| i <= 12) {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Bounded XML text extractor for fallback slide parts (`<a:t>` and `<c:v>`),
/// catching SmartArt, charts, `mc:AlternateContent`, or unparsed groups.
fn extract_xml_text_runs(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        let after_lt = &rest[lt + 1..];
        let Some(gt) = after_lt.find('>') else {
            break;
        };
        let tag = after_lt[..gt].trim();
        let after_tag = &after_lt[gt + 1..];
        let tag_name = tag.split_whitespace().next().unwrap_or("");
        if tag_name == "/a:p" {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            rest = after_tag;
            continue;
        }
        let close_tag = if !tag.ends_with('/') && (tag_name == "a:t" || tag_name == "c:v") {
            Some(if tag_name == "a:t" {
                "</a:t>"
            } else {
                "</c:v>"
            })
        } else {
            None
        };
        if let Some(end_marker) = close_tag
            && let Some(end_idx) = after_tag.find(end_marker)
        {
            let run = unescape_xml_entities(&after_tag[..end_idx]);
            if !run.is_empty() {
                if !out.is_empty()
                    && !out.ends_with(['\n', ' ', '\t'])
                    && !run.starts_with([' ', '\t', '.', ',', ';', ':'])
                {
                    out.push(' ');
                }
                out.push_str(&run);
            }
            rest = &after_tag[end_idx + end_marker.len()..];
            continue;
        }
        rest = after_tag;
    }
    sanitize_slide_text(out.trim())
}

fn read_zip_text_bounded<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    exact_name: &str,
) -> Option<String> {
    let mut entry = archive.by_name(exact_name).ok()?;
    if entry.size() > MAX_XML_PART_BYTES {
        return None;
    }
    let mut buf = Vec::with_capacity((entry.size() as usize).min(64 * 1024));
    let mut limited = (&mut entry).take(MAX_XML_PART_BYTES + 1);
    limited.read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_XML_PART_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn extract_slide_xml_fallback(bytes: &[u8], slide_number: usize) -> String {
    let Ok(mut archive) = ZipArchive::new(Cursor::new(bytes)) else {
        return String::new();
    };
    let part = format!("ppt/slides/slide{slide_number}.xml");
    read_zip_text_bounded(&mut archive, &part)
        .map(|xml| extract_xml_text_runs(&xml))
        .unwrap_or_default()
}

fn slide_number_from_part(name: &str) -> Option<usize> {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .strip_prefix("ppt/slides/slide")?
        .strip_suffix(".xml")?;
    stem.parse::<usize>().ok().filter(|n| *n > 0)
}

/// Fallback per-slide `(1_based_slide, body, notes)` extractor used when
/// `preflight` succeeds on a valid package whose layout/validation tripped `deckcraft_pptx`.
fn extract_raw_xml_slides(bytes: &[u8]) -> Result<Vec<(usize, String, String)>> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| invalid(format!("malformed PPTX package: {error}")))?;
    let mut slide_parts: Vec<(usize, String)> = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| invalid(format!("malformed PPTX part {index}: {error}")))?;
        let name = entry.name().to_owned();
        if is_slide_part(&name.to_ascii_lowercase())
            && let Some(num) = slide_number_from_part(&name)
        {
            slide_parts.push((num, name));
        }
    }
    slide_parts.sort_by_key(|(num, _)| *num);
    let mut out = Vec::with_capacity(slide_parts.len());
    for (idx, (num, part)) in slide_parts.into_iter().enumerate() {
        let body = read_zip_text_bounded(&mut archive, &part)
            .map(|xml| extract_xml_text_runs(&xml))
            .unwrap_or_default();
        let notes_part = format!("ppt/notesSlides/notesSlide{num}.xml");
        let notes = read_zip_text_bounded(&mut archive, &notes_part)
            .map(|xml| extract_xml_text_runs(&xml))
            .unwrap_or_default();
        out.push((idx + 1, body, notes));
    }
    Ok(out)
}

struct ExtractedSlide {
    slide: usize,
    title: String,
    text: String,
    notes: String,
    pictures: usize,
}

fn extract_all_slides(bytes: &[u8]) -> Result<(usize, Vec<ExtractedSlide>)> {
    preflight(bytes)?;
    match open(bytes) {
        Ok(presentation) => {
            let media_parts = presentation
                .media
                .iter()
                .filter(|media| media.link.is_none() && !media.data.is_empty())
                .count();
            let mut slides = Vec::with_capacity(presentation.slides.len());
            for (index, slide) in presentation.slides.iter().enumerate() {
                let slide_num = index + 1;
                let ordered = ordered_shapes(slide);
                let facts = slide_facts(&ordered);
                let mut body = sanitize_slide_text(&slide_body_text(slide));
                if body.trim().is_empty() {
                    let fallback = extract_slide_xml_fallback(bytes, slide_num);
                    if !fallback.trim().is_empty() {
                        body = fallback;
                    }
                }
                let notes = sanitize_slide_text(slide.notes.text().trim());
                let mut title = slide_title(slide);
                if title.is_empty() {
                    title = body
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                        .map(|line| truncate_chars(line, MAX_TITLE_CHARS))
                        .unwrap_or_default();
                }
                slides.push(ExtractedSlide {
                    slide: slide_num,
                    title,
                    text: body,
                    notes,
                    pictures: facts.pictures,
                });
            }
            Ok((media_parts, slides))
        }
        Err(_) => {
            let raw = extract_raw_xml_slides(bytes)?;
            let mut slides = Vec::with_capacity(raw.len());
            for (slide_num, body, notes) in raw {
                let title = body
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(|line| truncate_chars(line, MAX_TITLE_CHARS))
                    .unwrap_or_default();
                slides.push(ExtractedSlide {
                    slide: slide_num,
                    title,
                    text: body,
                    notes,
                    pictures: 0,
                });
            }
            Ok((0, slides))
        }
    }
}

/// Extract per-slide text (shapes, tables, XML fallback, speaker notes) for
/// indexing and full-deck reading. Returns `(1_based_slide, combined_text)`.
pub fn extract_slide_pages(bytes: &[u8]) -> Result<Vec<(usize, String)>> {
    let (_, slides) = extract_all_slides(bytes)?;
    Ok(slides
        .into_iter()
        .map(|s| {
            let mut combined = s.text;
            if !s.notes.trim().is_empty() {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(&format!("speaker notes:\n{}", s.notes.trim()));
            }
            (s.slide, combined)
        })
        .collect())
}

fn sniff_raster_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

fn rels_targets_from_xml(xml: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("Target=\"") {
        let after = &rest[pos + "Target=\"".len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let target = &after[..end];
        if let Some(media_idx) = target.to_ascii_lowercase().find("media/") {
            targets.push(format!("ppt/{}", target[media_idx..].to_ascii_lowercase()));
        }
        rest = &after[end + 1..];
    }
    targets
}

/// Extract bounded embedded raster images (`png`, `jpeg`, `webp`, `gif`) from
/// a `.pptx` package in slide order, returning `(1_based_slide_or_index, mime, bytes)`.
/// Prefers substantial images (`>= 2 KiB`) so tiny decorative icons do not
/// crowd out full slide artwork, falling back to smaller images if needed.
pub fn extract_slide_images(
    bytes: &[u8],
    max_images: usize,
    max_image_bytes: usize,
) -> Vec<(usize, String, Vec<u8>)> {
    if max_images == 0 || max_image_bytes == 0 || preflight(bytes).is_err() {
        return Vec::new();
    }
    let Ok(mut archive) = ZipArchive::new(Cursor::new(bytes)) else {
        return Vec::new();
    };
    let mut by_lower: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut rels_parts: Vec<(usize, String)> = Vec::new();
    let mut fallback_media: Vec<String> = Vec::new();
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        let lower = entry.name().to_ascii_lowercase();
        by_lower.insert(lower.clone(), index);
        if let Some(rest) = lower.strip_prefix("ppt/slides/_rels/slide")
            && let Some(num_str) = rest.strip_suffix(".xml.rels")
            && let Ok(slide_num) = num_str.parse::<usize>()
        {
            rels_parts.push((slide_num, lower));
        } else if lower.starts_with("ppt/media/") {
            fallback_media.push(lower);
        }
    }
    rels_parts.sort_by_key(|(num, _)| *num);
    fallback_media.sort();

    let mut ordered_candidates: Vec<(usize, String)> = Vec::new();
    let mut seen_parts = HashSet::new();
    for (slide_num, rels_lower) in rels_parts {
        let Some(&idx) = by_lower.get(&rels_lower) else {
            continue;
        };
        let xml = {
            let Ok(mut entry) = archive.by_index(idx) else {
                continue;
            };
            if entry.size() > MAX_XML_PART_BYTES {
                continue;
            }
            let mut s = String::new();
            if entry.read_to_string(&mut s).is_err() {
                continue;
            }
            s
        };
        for media_lower in rels_targets_from_xml(&xml) {
            if seen_parts.insert(media_lower.clone()) {
                ordered_candidates.push((slide_num, media_lower));
            }
        }
    }
    for media_lower in fallback_media {
        if seen_parts.insert(media_lower.clone()) {
            ordered_candidates.push((ordered_candidates.len() + 1, media_lower));
        }
    }

    let mut substantial = Vec::new();
    let mut small = Vec::new();
    for (slide_num, media_lower) in ordered_candidates {
        if substantial.len() >= max_images {
            break;
        }
        let Some(&idx) = by_lower.get(&media_lower) else {
            continue;
        };
        let Ok(mut entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.size() == 0 || entry.size() > max_image_bytes as u64 {
            continue;
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        if (&mut entry)
            .take(max_image_bytes as u64 + 1)
            .read_to_end(&mut data)
            .is_err()
        {
            continue;
        }
        if data.is_empty() || data.len() > max_image_bytes {
            continue;
        }
        let Some(mime) = sniff_raster_image_mime(&data) else {
            continue;
        };
        if data.len() >= MIN_SUBSTANTIAL_IMAGE_BYTES {
            substantial.push((slide_num, mime.to_owned(), data));
        } else if substantial.is_empty() && small.len() < max_images {
            small.push((slide_num, mime.to_owned(), data));
        }
    }
    if substantial.is_empty() {
        small
    } else {
        substantial
    }
}

/// Plain text of every slide, slide by slide, including tables and speaker notes,
/// bounded by `max_chars`. Each slide starts with a `--- slide N ---` marker.
/// Used by `local_extract` and chat attachments; the package is read only.
pub fn slide_plain_text(bytes: &[u8], max_chars: usize) -> Result<String> {
    let pages = extract_slide_pages(bytes)?;
    let mut out = String::new();
    let mut written = 0usize;
    for (slide_num, body) in pages {
        if written >= max_chars {
            out.push_str("[more slides not shown: text limit reached]\n");
            break;
        }
        let mut section = format!("--- slide {slide_num} ---\n");
        if !body.trim().is_empty() {
            section.push_str(body.trim());
            section.push('\n');
        }
        written += section.chars().count();
        out.push_str(&section);
    }
    Ok(out)
}

/// One slide's title and text for a read-only preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxSlideText {
    /// 1-based slide number.
    pub slide: usize,
    /// The title placeholder's text, or the first non-empty text line.
    pub title: String,
    /// Shape and table text plus speaker notes, control characters stripped.
    /// Capped at `max_chars_per_slide` by [`slide_preview`].
    pub text: String,
    /// True when `text` was capped.
    pub truncated: bool,
}

/// A bounded per-slide text preview of a package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxTextPreview {
    /// Total slides in the package; `slides` is capped at `max_slides`.
    pub slide_count: usize,
    pub slides: Vec<PptxSlideText>,
    /// True when the slide list was capped.
    pub truncated: bool,
}

/// Per-slide title + text for a read-only preview.
///
/// Reuses the [`open`] preflight (32 MiB, 500 slides, no macros, no
/// encryption), so a hostile package is rejected before parsing. The text is
/// the owner's own file content, returned as data: control characters are
/// stripped and the caller caps the length, exactly as the artifact preview
/// does — it is never executed, rendered as HTML, or passed to the model.
pub fn slide_preview(
    bytes: &[u8],
    max_slides: usize,
    max_chars_per_slide: usize,
) -> Result<PptxTextPreview> {
    let presentation = open(bytes)?;
    let slide_count = presentation.slides.len();
    let mut slides = Vec::with_capacity(slide_count.min(max_slides));
    for slide in presentation.slides.iter().take(max_slides) {
        let mut text = slide_body_text(slide);
        if text.trim().is_empty() {
            let fallback = extract_slide_xml_fallback(bytes, slides.len() + 1);
            if !fallback.trim().is_empty() {
                text = fallback;
            }
        }
        let notes = slide.notes.text();
        if !notes.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!("speaker notes:\n{}", notes.trim()));
        }
        let text = sanitize_slide_text(&text);
        let truncated = text.chars().count() > max_chars_per_slide;
        let text = truncate_chars(&text, max_chars_per_slide);
        slides.push(PptxSlideText {
            slide: slides.len() + 1,
            title: slide_title(slide),
            text,
            truncated,
        });
    }
    Ok(PptxTextPreview {
        slide_count,
        truncated: slide_count > slides.len(),
        slides,
    })
}

/// Human-readable summary.
///
/// This is the text the model actually reads, so it carries the shape indices
/// `pptx_edit` consumes. The listing is capped three ways — slides, shapes per
/// slide, and total shape lines — so a large package cannot flood the context.
/// The complete listing stays in the tool's structured data, and the counts in
/// the header are always complete.
fn info_content(info: &PptxInfo) -> String {
    const MAX_CONTENT_SLIDES: usize = 60;
    const MAX_CONTENT_SHAPES: usize = 40;
    const MAX_CONTENT_SHAPE_LINES: usize = 300;

    let mut out = format!(
        "slides: {}\ntext characters: {}\nshapes: {}\nmedia parts: {}\nlinked media: {}\nnotes: {}\nlinks: {}\n",
        info.slide_count,
        info.text_chars,
        info.shapes,
        info.media_parts,
        info.linked_media,
        info.has_notes,
        info.has_links
    );
    if info.truncated {
        out.push_str(
            "truncated: true (the listing below is partial; the counts above are complete)\n",
        );
    }
    let mut lines = 0usize;
    for slide in info.slides.iter().take(MAX_CONTENT_SLIDES) {
        out.push_str(&format!(
            "slide {}: {} ({} chars, {} shapes, {} pictures, notes: {}, links: {})\n",
            slide.slide,
            slide.title,
            slide.text_chars,
            slide.shapes,
            slide.pictures,
            slide.has_notes,
            slide.has_links
        ));
        let mut printed = 0usize;
        for shape in slide.shape_list.iter().take(MAX_CONTENT_SHAPES) {
            if lines >= MAX_CONTENT_SHAPE_LINES {
                out.push_str("  ... shape listing stopped at the reply budget\n");
                return out;
            }
            out.push_str(&format!(
                "  shape {}: {} ({} chars)",
                shape.index, shape.kind, shape.chars
            ));
            if shape.has_image {
                out.push_str(" [image]");
            }
            if !shape.text.is_empty() {
                out.push_str(&format!(" \"{}\"", shape.text));
            }
            out.push('\n');
            printed += 1;
            lines += 1;
        }
        if printed < slide.shapes {
            out.push_str(&format!(
                "  ... {} more shape(s) not listed\n",
                slide.shapes - printed
            ));
        }
    }
    if info.slides.len() > MAX_CONTENT_SLIDES {
        out.push_str(&format!(
            "... {} more slide(s) not listed\n",
            info.slides.len() - MAX_CONTENT_SLIDES
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Edits
// ---------------------------------------------------------------------------

/// A bounded edit of an existing package. Slide and shape indices are 1-based
/// and always refer to the *input* deck.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PptxEdit {
    /// Replace the text of a shape, keeping its first run's formatting.
    #[serde(default)]
    pub set_text: Vec<SetText>,
    /// Slide numbers to remove.
    #[serde(default)]
    pub delete_slides: Vec<u32>,
    /// Complete order of the surviving slides; omitted keeps their order.
    #[serde(default)]
    pub reorder_slides: Option<Vec<u32>>,
    /// Literal find-and-replace across slide shapes, tables, and notes.
    #[serde(default)]
    pub find_replace: Vec<PptxFindReplace>,
    /// Duplicate existing template slides (preserving layout and theme).
    #[serde(default)]
    pub duplicate_slide: Vec<DuplicateSlide>,
    /// Update speaker notes on specific slides.
    #[serde(default)]
    pub set_notes: Vec<SetNotes>,
}

/// One `set_text` operation.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetText {
    /// 1-based slide number.
    pub slide: u32,
    /// 1-based shape index in depth-first order on that slide. This is the
    /// `index` `pptx_inspect` lists for the shape.
    pub shape: u32,
    /// Replacement text, at most [`MAX_TEXT_CHARS`] characters.
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PptxFindReplace {
    pub find: String,
    pub replace: String,
    #[serde(default)]
    pub slide: Option<u32>,
    #[serde(default)]
    pub match_case: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateSlide {
    /// 1-based slide number to clone.
    pub slide: u32,
    /// Optional 1-based position where the clone is inserted (defaults to end).
    #[serde(default)]
    pub insert_at: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetNotes {
    pub slide: u32,
    pub text: String,
}

struct EditSummary {
    set_text: usize,
    deleted: usize,
    reordered: bool,
    slides: usize,
    replaced: usize,
    duplicated: usize,
    notes_updated: usize,
}

fn check_slide(slide: u32, total: usize) -> Result<()> {
    if slide == 0 || slide as usize > total {
        return Err(invalid(format!("slide {slide} is outside 1..={total}")));
    }
    Ok(())
}

/// Replace a body's text while keeping the first paragraph's and first run's
/// formatting, so an edit does not reset the owner's styling.
fn replace_text(body: &mut TextBody, text: &str) {
    let normalised = text.replace("\r\n", "\n").replace('\r', "\n");
    let template = body.paragraphs.first();
    let props = template
        .map(|paragraph| paragraph.props.clone())
        .unwrap_or_default();
    let level = template.map(|paragraph| paragraph.level).unwrap_or(0);
    let run = template
        .and_then(|paragraph| paragraph.runs.first())
        .map(|run| run.props.clone())
        .unwrap_or_default();
    body.paragraphs = normalised
        .split('\n')
        .map(|line| Paragraph {
            level,
            props: props.clone(),
            runs: if line.is_empty() {
                Vec::new()
            } else {
                vec![Run::with(line, run.clone())]
            },
            ..Default::default()
        })
        .collect();
}

/// A validated `set_text` target: the slide position and the shape id.
struct TextTarget {
    slide: usize,
    shape: ShapeId,
    text: String,
}

/// Resolve one `set_text` operation, checking the index and that the shape can
/// hold text. Nothing is mutated.
///
/// The index is resolved through [`ordered_shapes`], the same function
/// `inspect` lists shapes with, so a listed index always addresses the shape it
/// was listed for.
fn text_target(presentation: &Presentation, operation: &SetText) -> Result<TextTarget> {
    let total = presentation.slides.len();
    check_slide(operation.slide, total)?;
    let index = operation.slide as usize - 1;
    let slide = presentation
        .slides
        .get(index)
        .ok_or_else(|| invalid(format!("slide {} is out of range", operation.slide)))?;
    let ordered = ordered_shapes(slide);
    let position = operation
        .shape
        .checked_sub(1)
        .ok_or_else(|| invalid("shape 0 is out of range"))? as usize;
    let count = ordered.len();
    let shape = *ordered.get(position).ok_or_else(|| {
        invalid(format!(
            "shape {} is outside 1..={count} on slide {}",
            operation.shape, operation.slide
        ))
    })?;
    let kind = shape_kind(shape);
    if kind != PptxShapeKind::Text {
        return Err(invalid(format!(
            "shape {} on slide {} is a {kind} and has no text body; set_text only addresses text shapes",
            operation.shape, operation.slide
        )));
    }
    Ok(TextTarget {
        slide: index,
        shape: shape.id,
        text: operation.text.clone(),
    })
}

fn apply_text_targets(presentation: &mut Presentation, targets: Vec<TextTarget>) -> Result<usize> {
    let mut applied = 0usize;
    for target in targets {
        let slide = presentation
            .slides
            .get_mut(target.slide)
            .ok_or_else(|| invalid("slide disappeared during the edit"))?;
        let slide = Arc::make_mut(slide);
        let shape = slide
            .shape_mut(target.shape)
            .ok_or_else(|| invalid("shape disappeared during the edit"))?;
        match shape.text.as_mut() {
            Some(body) => replace_text(body, &target.text),
            None => shape.text = Some(TextBody::from_text(&target.text)),
        }
        applied += 1;
    }
    Ok(applied)
}

/// Drop section and custom-show entries that name a removed slide.
fn prune_slide_references(presentation: &mut Presentation) {
    let ids: HashSet<SlideId> = presentation.slides.iter().map(|slide| slide.id).collect();
    for section in &mut presentation.sections {
        section.slides.retain(|id| ids.contains(id));
    }
    for show in &mut presentation.custom_shows {
        show.slides.retain(|id| ids.contains(id));
    }
}

/// Validate and apply one edit. Every index is checked before anything mutates.
fn apply_edit(presentation: &mut Presentation, edit: &PptxEdit) -> Result<EditSummary> {
    let total = presentation.slides.len();
    if total == 0 {
        return Err(invalid("PPTX has no slides"));
    }
    if edit.set_text.is_empty()
        && edit.delete_slides.is_empty()
        && edit.reorder_slides.is_none()
        && edit.find_replace.is_empty()
        && edit.duplicate_slide.is_empty()
        && edit.set_notes.is_empty()
    {
        return Err(invalid("the edit spec is empty"));
    }
    if edit.set_text.len() > MAX_EDIT_OPS
        || edit.find_replace.len() > MAX_EDIT_OPS
        || edit.duplicate_slide.len() > MAX_EDIT_OPS
        || edit.set_notes.len() > MAX_EDIT_OPS
    {
        return Err(invalid(format!(
            "edit lists more than {MAX_EDIT_OPS} operations"
        )));
    }
    for operation in &edit.set_text {
        if operation.text.chars().count() > MAX_TEXT_CHARS {
            return Err(invalid(format!(
                "replacement text exceeds {MAX_TEXT_CHARS} characters"
            )));
        }
    }
    for fr in &edit.find_replace {
        if fr.find.is_empty() {
            return Err(invalid("find_replace.find must not be empty"));
        }
        if fr.find.chars().count() > MAX_TEXT_CHARS || fr.replace.chars().count() > MAX_TEXT_CHARS {
            return Err(invalid(format!(
                "find_replace text exceeds {MAX_TEXT_CHARS} characters"
            )));
        }
        if let Some(slide) = fr.slide {
            check_slide(slide, total)?;
        }
    }
    for dup in &edit.duplicate_slide {
        check_slide(dup.slide, total)?;
    }
    for note in &edit.set_notes {
        check_slide(note.slide, total)?;
        if note.text.chars().count() > MAX_TEXT_CHARS {
            return Err(invalid(format!(
                "set_notes text exceeds {MAX_TEXT_CHARS} characters"
            )));
        }
    }
    // Resolve every text target before anything mutates, so a bad index or a
    // shape that cannot hold text rejects the whole edit.
    let mut targets = Vec::with_capacity(edit.set_text.len());
    for operation in &edit.set_text {
        targets.push(text_target(presentation, operation)?);
    }

    let mut deleted = BTreeSet::new();
    for slide in &edit.delete_slides {
        check_slide(*slide, total)?;
        if !deleted.insert(*slide) {
            return Err(invalid(format!("slide {slide} is deleted twice")));
        }
    }
    let surviving: Vec<u32> = (1..=total as u32)
        .filter(|slide| !deleted.contains(slide))
        .collect();
    if surviving.is_empty() {
        return Err(invalid("the edit deletes every slide"));
    }

    let order = match &edit.reorder_slides {
        Some(order) => {
            if order.len() != surviving.len() {
                return Err(invalid(format!(
                    "reorder_slides must list all {} surviving slides",
                    surviving.len()
                )));
            }
            let mut seen = BTreeSet::new();
            for slide in order {
                if !surviving.contains(slide) {
                    return Err(invalid(format!(
                        "reorder_slides names slide {slide}, which is deleted or out of range"
                    )));
                }
                if !seen.insert(*slide) {
                    return Err(invalid(format!("reorder_slides names slide {slide} twice")));
                }
            }
            order.clone()
        }
        None => surviving.clone(),
    };

    let set = apply_text_targets(presentation, targets)?;

    let mut notes_updated = 0usize;
    for note in &edit.set_notes {
        if let Some(slide_arc) = presentation.slides.get_mut(note.slide as usize - 1) {
            let slide = Arc::make_mut(slide_arc);
            replace_text(&mut slide.notes, &note.text);
            notes_updated += 1;
        }
    }

    let mut replaced = 0usize;
    for fr in &edit.find_replace {
        let indices: Vec<usize> = match fr.slide {
            Some(s) => vec![s as usize - 1],
            None => (0..presentation.slides.len()).collect(),
        };
        for idx in indices {
            if let Some(slide_arc) = presentation.slides.get_mut(idx) {
                let slide = Arc::make_mut(slide_arc);
                replaced +=
                    replace_in_shapes(&mut slide.shapes, &fr.find, &fr.replace, fr.match_case, 0);
                replaced += replace_in_body(&mut slide.notes, &fr.find, &fr.replace, fr.match_case);
            }
        }
    }

    // Delete and reorder in one pass over the original slide list.
    let mut slots: Vec<Option<Arc<Slide>>> = std::mem::take(&mut presentation.slides)
        .into_iter()
        .map(Some)
        .collect();
    let mut slides = Vec::with_capacity(order.len() + edit.duplicate_slide.len());
    for index in &order {
        if let Some(slide) = slots.get_mut(*index as usize - 1).and_then(Option::take) {
            slides.push(slide);
        }
    }
    presentation.slides = slides;

    let mut duplicated = 0usize;
    for dup in &edit.duplicate_slide {
        let src_idx = dup.slide as usize - 1;
        if let Some(src) = presentation.slides.get(src_idx).cloned() {
            let mut cloned = (*src).clone();
            cloned.id = SlideId(
                presentation
                    .alloc_id()
                    .ok_or_else(|| SeraError::Internal("alloc_id failed".into()))?,
            );
            let insert_idx = dup
                .insert_at
                .map(|p| (p.saturating_sub(1) as usize).min(presentation.slides.len()))
                .unwrap_or(presentation.slides.len());
            presentation.slides.insert(insert_idx, Arc::new(cloned));
            duplicated += 1;
        }
    }

    prune_slide_references(presentation);

    Ok(EditSummary {
        set_text: set,
        deleted: deleted.len(),
        reordered: edit.reorder_slides.is_some(),
        slides: presentation.slides.len(),
        replaced,
        duplicated,
        notes_updated,
    })
}

fn replace_in_body(body: &mut TextBody, find: &str, replace: &str, match_case: bool) -> usize {
    let mut count = 0usize;
    let needle_lower = if match_case {
        String::new()
    } else {
        find.to_lowercase()
    };
    for paragraph in &mut body.paragraphs {
        for run in &mut paragraph.runs {
            if match_case {
                if run.text.contains(find) {
                    count += run.text.matches(find).count();
                    run.text = run.text.replace(find, replace);
                }
            } else {
                let lower = run.text.to_lowercase();
                if lower.contains(&needle_lower) {
                    let mut out = String::with_capacity(run.text.len());
                    let mut pos = 0usize;
                    for (idx, _) in lower.match_indices(&needle_lower) {
                        if let Some(prefix) = run.text.get(pos..idx) {
                            out.push_str(prefix);
                            out.push_str(replace);
                            pos = idx + needle_lower.len();
                            count += 1;
                        }
                    }
                    if let Some(tail) = run.text.get(pos..) {
                        out.push_str(tail);
                    }
                    run.text = out;
                }
            }
        }
    }
    count
}

fn replace_in_shapes(
    shapes: &mut [Shape],
    find: &str,
    replace: &str,
    match_case: bool,
    depth: usize,
) -> usize {
    if depth > MAX_SHAPE_DEPTH {
        return 0;
    }
    let mut count = 0usize;
    for shape in shapes.iter_mut() {
        if let Some(body) = shape.text.as_mut() {
            count += replace_in_body(body, find, replace, match_case);
        }
        match &mut shape.kind {
            ShapeKind::Table(table) => {
                for row in &mut table.rows {
                    for cell in &mut row.cells {
                        count += replace_in_body(&mut cell.text, find, replace, match_case);
                    }
                }
            }
            ShapeKind::Group { children, .. } => {
                count += replace_in_shapes(children, find, replace, match_case, depth + 1);
            }
            _ => {}
        }
    }
    count
}

// ---------------------------------------------------------------------------
// Link stripping
// ---------------------------------------------------------------------------

fn strip_body(body: &mut TextBody, removed: &mut usize) {
    for paragraph in &mut body.paragraphs {
        for run in &mut paragraph.runs {
            if run.props.link.take().is_some() {
                *removed += 1;
            }
            if run.props.hover.take().is_some() {
                *removed += 1;
            }
        }
    }
}

fn strip_shapes(shapes: &mut [Shape], removed: &mut usize, depth: usize) {
    if depth > MAX_SHAPE_DEPTH {
        return;
    }
    for shape in shapes.iter_mut() {
        if shape.click.take().is_some() {
            *removed += 1;
        }
        if shape.hover.take().is_some() {
            *removed += 1;
        }
        if let Some(body) = shape.text.as_mut() {
            strip_body(body, removed);
        }
        match &mut shape.kind {
            ShapeKind::Group { children, .. } => strip_shapes(children, removed, depth + 1),
            ShapeKind::Table(table) => {
                for row in &mut table.rows {
                    for cell in &mut row.cells {
                        strip_body(&mut cell.text, removed);
                    }
                }
            }
            _ => {}
        }
    }
}

fn strip_master(master: &mut deckcraft_model::Master, removed: &mut usize) {
    strip_shapes(&mut master.shapes, removed, 0);
    for layout in &mut master.layouts {
        strip_shapes(&mut layout.shapes, removed, 0);
    }
}

/// Drop every hyperlink and external media link from the model.
///
/// The writer only emits an external relationship for a link it still holds, so
/// clearing them here is what keeps `TargetMode="External"` out of the package.
/// Internal relationships (a slide jump, an embedded clip) are unaffected.
fn strip_links(presentation: &mut Presentation) -> usize {
    let mut removed = 0usize;
    for slide in &mut presentation.slides {
        let slide = Arc::make_mut(slide);
        strip_shapes(&mut slide.shapes, &mut removed, 0);
        strip_body(&mut slide.notes, &mut removed);
    }
    for master in &mut presentation.masters {
        strip_master(Arc::make_mut(master), &mut removed);
    }
    for master in [
        presentation.notes_master.as_mut(),
        presentation.handout_master.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        strip_master(Arc::make_mut(master), &mut removed);
    }
    for media in &mut presentation.media {
        if media.link.take().is_some() {
            removed += 1;
        }
    }
    removed
}

/// Refuse to store an export that still carries an external relationship.
///
/// Only `.rels` parts are checked: `a:hlinkClick` alone is not proof of a link
/// out of the package (the writer emits one with an internal `ppaction://media`
/// action for every audio or video shape), while every external target is
/// written as `TargetMode="External"`.
fn verify_export(bytes: &[u8]) -> Result<()> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| SeraError::Internal(format!("exported package is unreadable: {error}")))?;
    if archive.len() > MAX_ZIP_PARTS {
        return Err(SeraError::Internal(
            "exported package has too many parts".into(),
        ));
    }
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| {
            SeraError::Internal(format!("exported part {index} is unreadable: {error}"))
        })?;
        let name = entry.name().to_ascii_lowercase();
        if !name.ends_with(".rels") {
            continue;
        }
        if entry.size() > MAX_XML_PART_BYTES {
            return Err(SeraError::Internal(format!(
                "exported part {name} is too large"
            )));
        }
        let mut xml = String::new();
        entry.read_to_string(&mut xml).map_err(|error| {
            SeraError::Internal(format!("cannot read exported part {name}: {error}"))
        })?;
        if xml.contains("TargetMode=\"External\"") {
            return Err(SeraError::Internal(format!(
                "exported part {name} still links outside the package"
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

fn reject_unknown_keys(args: &Value, allowed: &[&str]) -> Result<()> {
    let Some(object) = args.as_object() else {
        return Err(invalid("arguments must be a JSON object"));
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(format!("unsupported argument: {key}")));
        }
    }
    Ok(())
}

fn argument<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn is_pptx_artifact(stored: &StoredArtifact) -> bool {
    Path::new(&stored.filename)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pptx"))
}

fn check_size(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_PPTX_BYTES {
        return Err(invalid(format!(
            "PPTX is {} bytes; the limit is {MAX_PPTX_BYTES} bytes (32 MiB)",
            bytes.len()
        )));
    }
    Ok(())
}

fn artifact_meta(filename: &str, source_artifact: Option<String>) -> ArtifactMeta {
    ArtifactMeta {
        title: filename.to_owned(),
        filename: filename.to_owned(),
        language: Language::En,
        source_artifact,
        created_at: Utc::now(),
    }
}

fn pdf_filename(source: &str) -> String {
    let stem = Path::new(source)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("deck");
    let stem: String = stem.chars().take(100).collect();
    format!("{stem}.pdf")
}

fn edited_filename(source: &str) -> String {
    let stem = Path::new(source)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("deck");
    let stem: String = stem.chars().take(120).collect();
    format!("{stem}-edited.pptx")
}

/// Import an owner-supplied package into the artifact store.
pub struct PptxImportTool {
    artifacts: Arc<ArtifactStore>,
    store: Store,
    inbox: PathBuf,
}

impl PptxImportTool {
    pub fn new(
        artifacts: Arc<ArtifactStore>,
        store: Store,
        inbox: impl Into<PathBuf>,
    ) -> Result<Self> {
        let inbox = inbox.into();
        std::fs::create_dir_all(&inbox)?;
        let inbox = inbox.canonicalize()?;
        Ok(Self {
            artifacts,
            store,
            inbox,
        })
    }
}

#[async_trait]
impl Tool for PptxImportTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "pptx_import".into(),
            description:
                "Import a .pptx from the configured inbox (or re-check an existing artifact hash) \
                 into the artifact store. Returns the slide count, text size, media part count, and \
                 whether notes or links are present. Bounded to 32 MiB, 500 slides, and 4096 package \
                 parts; password-protected packages and packages carrying a VBA project are \
                 rejected. Images survive a later edit; hyperlinks are dropped on export."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the configured inbox"},
                    "artifact": {"type": "string", "description": "Artifact hash of an already imported package"}
                },
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        reject_unknown_keys(&args, &["path", "artifact"])?;
        let path = argument(&args, "path").map(str::to_owned);
        let artifact = argument(&args, "artifact").map(str::to_owned);
        let (hash, filename, info, source) = match (path, artifact) {
            (Some(path), None) => {
                let artifacts = self.artifacts.clone();
                let inbox = self.inbox.clone();
                let user_id = context.user_id.clone();
                let (stored, info) = tokio::task::spawn_blocking(move || {
                    artifacts.ingest_inbox_file(
                        &inbox,
                        &user_id,
                        &path,
                        &["pptx"],
                        MAX_PPTX_BYTES,
                        summarize,
                    )
                })
                .await
                .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;
                (stored.hash, stored.filename, info, None)
            }
            (None, Some(hash)) => {
                if !self.store.user_owns_artifact(&context.user_id, &hash)? {
                    return Err(SeraError::Forbidden(
                        "that artifact does not belong to this account".into(),
                    ));
                }
                let stored = self.artifacts.load(&hash)?;
                if !is_pptx_artifact(&stored) {
                    return Err(invalid("artifact is not a .pptx package"));
                }
                check_size(&stored.bytes)?;
                let bytes = stored.bytes;
                let info = tokio::task::spawn_blocking(move || summarize(&bytes))
                    .await
                    .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;
                (stored.hash, stored.filename, info, Some(hash))
            }
            (Some(_), Some(_)) => return Err(invalid("provide either path or artifact, not both")),
            (None, None) => return Err(invalid("path or artifact is required")),
        };

        self.store.record_audit(
            &context.actor,
            "pptx.imported",
            Some("pptx_import"),
            context.task_id.as_deref(),
            None,
            None,
            None,
            Some(&json!({
                "artifact_hash": hash.clone(),
                "source_artifact": source,
                "slides": info.slide_count,
                "media_parts": info.media_parts,
                "has_notes": info.has_notes,
                "has_links": info.has_links,
            })),
        )?;

        let result = json!({
            "artifact_hash": hash.clone(),
            "source_artifact": source,
            "filename": filename.clone(),
            "slides": info.slide_count,
            "text_chars": info.text_chars,
            "shapes": info.shapes,
            "media_parts": info.media_parts,
            "linked_media": info.linked_media,
            "has_notes": info.has_notes,
            "has_links": info.has_links,
        });
        Ok(ToolOutput {
            content: format!(
                "{}\nfilename: {}\nartifact: {}\n",
                info_content(&info),
                filename,
                hash
            ),
            data: Some(result),
            artifact_path: Some(format!("artifacts/{filename}")),
            artifact_hash: Some(hash),
            filename: Some(filename),
            destination: None,
            cards: Vec::new(),
        })
    }
}

/// Render a `.pptx` to PDF with the DeckCraft PDF exporter.
///
/// This is the conversion path for an owner deck: the slides are rendered at
/// their own size with a selectable text layer. It does not rebuild the deck
/// from a `DeckSpec`.
pub struct PptxPdfTool {
    artifacts: Arc<ArtifactStore>,
    store: Store,
    inbox: PathBuf,
}

impl PptxPdfTool {
    pub fn new(
        artifacts: Arc<ArtifactStore>,
        store: Store,
        inbox: impl Into<PathBuf>,
    ) -> Result<Self> {
        let inbox = inbox.into();
        std::fs::create_dir_all(&inbox)?;
        let inbox = inbox.canonicalize()?;
        Ok(Self {
            artifacts,
            store,
            inbox,
        })
    }
}

#[async_trait]
impl Tool for PptxPdfTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "pptx_pdf".into(),
            description:
                "Render a .pptx to PDF. Accepts an inbox path or an artifact hash. The slides are \
                 exported at their own size with a selectable text layer; the result is stored as \
                 a new PDF artifact whose source_artifact is the package. Bounded to 32 MiB and \
                 500 slides; password-protected packages and packages carrying a VBA project are \
                 rejected."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the configured inbox"},
                    "artifact": {"type": "string", "description": "Artifact hash of an imported .pptx"},
                    "filename": {"type": "string", "description": "Optional artifact filename ending in .pdf"}
                },
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        reject_unknown_keys(&args, &["path", "artifact", "filename"])?;
        let path = argument(&args, "path").map(str::to_owned);
        let artifact = argument(&args, "artifact").map(str::to_owned);
        let (bytes, source_name, source_artifact) = match (path, artifact) {
            (Some(path), None) => {
                let artifacts = self.artifacts.clone();
                let inbox = self.inbox.clone();
                let user_id = context.user_id.clone();
                let (stored, _) = tokio::task::spawn_blocking(move || {
                    artifacts.ingest_inbox_file(
                        &inbox,
                        &user_id,
                        &path,
                        &["pptx"],
                        MAX_PPTX_BYTES,
                        summarize,
                    )
                })
                .await
                .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;
                (stored.bytes, stored.filename, stored.hash)
            }
            (None, Some(hash)) => {
                if !self.store.user_owns_artifact(&context.user_id, &hash)? {
                    return Err(SeraError::Forbidden(
                        "that artifact does not belong to this account".into(),
                    ));
                }
                let stored = self.artifacts.load(&hash)?;
                if !is_pptx_artifact(&stored) {
                    return Err(invalid("artifact is not a .pptx package"));
                }
                check_size(&stored.bytes)?;
                (stored.bytes, stored.filename, stored.hash)
            }
            (Some(_), Some(_)) => {
                return Err(invalid("provide either path or artifact, not both"));
            }
            (None, None) => {
                return Err(invalid("path or artifact is required"));
            }
        };

        let filename = match argument(&args, "filename") {
            Some(filename) => {
                if !filename.to_ascii_lowercase().ends_with(".pdf") {
                    return Err(invalid("filename must end with .pdf"));
                }
                if filename.chars().count() > 120 {
                    return Err(invalid("filename is longer than 120 characters"));
                }
                filename.to_owned()
            }
            None => pdf_filename(&source_name),
        };
        let pdf = tokio::task::spawn_blocking(move || {
            let presentation = open(&bytes)?;
            deckcraft_pdf::export(&presentation, &deckcraft_pdf::PdfOptions::default())
                .map_err(|error| SeraError::Internal(format!("cannot render pptx to PDF: {error}")))
        })
        .await
        .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;

        let stored = self.artifacts.save(
            &pdf,
            &filename,
            artifact_meta(&filename, Some(source_artifact.clone())),
        )?;
        self.store.record_audit(
            &context.actor,
            "pptx.pdf_exported",
            Some("pptx_pdf"),
            context.task_id.as_deref(),
            None,
            None,
            None,
            Some(&json!({
                "artifact_hash": stored.hash,
                "source_artifact": source_artifact,
            })),
        )?;
        Ok(ToolOutput {
            content: format!(
                "filename: {}\nartifact: {}\nsource_artifact: {}\n",
                stored.filename, stored.hash, source_artifact
            ),
            data: Some(json!({
                "artifact_hash": stored.hash,
                "filename": stored.filename,
                "source_artifact": source_artifact,
            })),
            artifact_path: Some(format!("artifacts/{}", stored.filename)),
            artifact_hash: Some(stored.hash),
            filename: Some(stored.filename),
            destination: None,
            cards: Vec::new(),
        })
    }
}

fn resolve_pptx_source(
    artifacts: &ArtifactStore,
    store: &Store,
    inbox: Option<&std::path::Path>,
    args: &Value,
    user_id: &str,
) -> Result<(Vec<u8>, String, Option<String>)> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let artifact = args
        .get("artifact")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match (path, artifact) {
        (Some(path), None) => {
            let inbox = inbox.ok_or_else(|| invalid("artifact is required"))?;
            let resolved = crate::user_inbox::resolve(inbox, user_id, path)?;
            let is_pptx = resolved
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pptx"));
            if !is_pptx {
                return Err(invalid("unsupported document type; use .pptx"));
            }
            let meta = std::fs::metadata(&resolved)?;
            if meta.len() > MAX_PPTX_BYTES as u64 {
                return Err(invalid(format!(
                    "PPTX is {} bytes; the limit is {MAX_PPTX_BYTES} bytes (32 MiB)",
                    meta.len()
                )));
            }
            let bytes = std::fs::read(&resolved)?;
            check_size(&bytes)?;
            let filename = resolved
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("deck.pptx")
                .to_owned();
            Ok((bytes, filename, None))
        }
        (None, Some(hash)) => {
            if !store.user_owns_artifact(user_id, hash)? {
                return Err(SeraError::Forbidden(
                    "that artifact does not belong to this account".into(),
                ));
            }
            let stored = artifacts.load(hash)?;
            if !is_pptx_artifact(&stored) {
                return Err(invalid("artifact is not a .pptx package"));
            }
            check_size(&stored.bytes)?;
            Ok((stored.bytes, stored.filename, Some(stored.hash)))
        }
        (Some(_), Some(_)) => Err(invalid("provide either path or artifact, not both")),
        (None, None) => Err(invalid("path or artifact is required")),
    }
}

/// Read-only summary of a stored package.
pub struct PptxInspectTool {
    artifacts: Arc<ArtifactStore>,
    store: Store,
    inbox: Option<PathBuf>,
}

impl PptxInspectTool {
    pub fn new(artifacts: Arc<ArtifactStore>, store: Store) -> Self {
        Self {
            artifacts,
            store,
            inbox: None,
        }
    }

    pub fn with_inbox(mut self, inbox: impl Into<PathBuf>) -> Self {
        self.inbox = Some(inbox.into());
        self
    }
}

#[async_trait]
impl Tool for PptxInspectTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "pptx_inspect".into(),
            description:
                "Read-only summary of a .pptx (by artifact hash or inbox path): slide count, \
                 per-slide title text and text character count, image/media part count, whether \
                 notes or links are present, and the shapes on each slide with the 1-based index \
                 that pptx_edit set_text takes."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "artifact": {"type": "string", "description": "Artifact hash of the package to inspect"},
                    "path": {"type": "string", "description": "Inbox path of the package to inspect (if no artifact hash)"}
                },
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        reject_unknown_keys(&args, &["artifact", "path"])?;
        let (bytes, filename, artifact_hash) = resolve_pptx_source(
            &self.artifacts,
            &self.store,
            self.inbox.as_deref(),
            &args,
            &context.user_id,
        )?;
        let info = tokio::task::spawn_blocking(move || summarize(&bytes))
            .await
            .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;
        let art_line = artifact_hash
            .as_deref()
            .map(|h| format!("\nartifact: {h}\n"))
            .unwrap_or_else(|| "\n".to_owned());
        Ok(ToolOutput {
            content: format!("{}{art_line}", info_content(&info)),
            data: Some(serde_json::to_value(&info)?),
            artifact_hash,
            filename: Some(filename),
            ..ToolOutput::default()
        })
    }
}

/// One slide returned by [`read_slides`] / `pptx_read`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxReadSlide {
    pub slide: usize,
    pub title: String,
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub pictures: usize,
    pub text_chars: usize,
}

/// Bounded full-text read result across a slice of slides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxReadResult {
    pub slide_count: usize,
    pub start_slide: usize,
    pub end_slide: usize,
    pub has_more: bool,
    pub truncated: bool,
    pub media_parts: usize,
    pub slides: Vec<PptxReadSlide>,
}

/// Read slides `start_slide..=end_slide` (bounded to `MAX_READ_SLIDES` and
/// `max_chars`) from an inbox or stored `.pptx` package.
pub fn read_slides(
    bytes: &[u8],
    start_slide: usize,
    end_slide: Option<usize>,
    max_chars: usize,
    include_notes: bool,
) -> Result<PptxReadResult> {
    let (media_parts, all) = extract_all_slides(bytes)?;
    let slide_count = all.len();
    if start_slide == 0 || start_slide > slide_count {
        return Err(invalid(format!(
            "start_slide {start_slide} is outside 1..={slide_count}"
        )));
    }
    let requested_end = end_slide
        .unwrap_or_else(|| start_slide.saturating_add(MAX_READ_SLIDES - 1))
        .min(slide_count);
    if requested_end < start_slide {
        return Err(invalid(format!(
            "end_slide ({requested_end}) cannot be before start_slide ({start_slide})"
        )));
    }
    let capped_end = requested_end.min(start_slide + MAX_READ_SLIDES - 1);
    let mut has_more = capped_end < slide_count;
    let mut truncated = requested_end > capped_end;
    let mut used_chars = 0usize;
    let mut slides = Vec::new();
    let mut actual_end = start_slide - 1;

    for s in all
        .into_iter()
        .filter(|s| s.slide >= start_slide && s.slide <= capped_end)
    {
        let notes = if include_notes {
            s.notes.clone()
        } else {
            String::new()
        };
        let slide_len = s.text.chars().count() + notes.chars().count();
        if !slides.is_empty() && used_chars.saturating_add(slide_len) > max_chars {
            truncated = true;
            has_more = true;
            break;
        }
        let budget_left = max_chars.saturating_sub(used_chars);
        let text = if s.text.chars().count() > budget_left {
            truncated = true;
            has_more = true;
            truncate_chars(&s.text, budget_left)
        } else {
            s.text
        };
        let after_text = used_chars.saturating_add(text.chars().count());
        let notes = if !notes.is_empty() && after_text + notes.chars().count() > max_chars {
            truncated = true;
            has_more = true;
            truncate_chars(&notes, max_chars.saturating_sub(after_text))
        } else {
            notes
        };
        used_chars = after_text.saturating_add(notes.chars().count());
        let text_chars = text.chars().count() + notes.chars().count();
        actual_end = s.slide;
        slides.push(PptxReadSlide {
            slide: s.slide,
            title: s.title,
            text,
            notes,
            pictures: s.pictures,
            text_chars,
        });
        if used_chars >= max_chars {
            if actual_end < slide_count {
                has_more = true;
            }
            break;
        }
    }

    Ok(PptxReadResult {
        slide_count,
        start_slide,
        end_slide: actual_end,
        has_more,
        truncated,
        media_parts,
        slides,
    })
}

/// Read-only full slide text extractor (`pptx_read`) accepting either an inbox
/// path or an imported artifact hash, with slide range pagination.
pub struct PptxReadTool {
    artifacts: Arc<ArtifactStore>,
    store: Store,
    inbox: PathBuf,
}

impl PptxReadTool {
    pub fn new(
        artifacts: Arc<ArtifactStore>,
        store: Store,
        inbox: impl Into<PathBuf>,
    ) -> Result<Self> {
        let inbox = inbox.into();
        std::fs::create_dir_all(&inbox)?;
        let inbox = inbox.canonicalize()?;
        Ok(Self {
            artifacts,
            store,
            inbox,
        })
    }

    fn resolve_bytes(&self, args: &Value, user_id: &str) -> Result<(Vec<u8>, String)> {
        let path = argument(args, "path");
        let artifact = argument(args, "artifact");
        match (path, artifact) {
            (Some(path), None) => {
                let resolved = crate::user_inbox::resolve(&self.inbox, user_id, path)?;
                let is_pptx = resolved
                    .extension()
                    .and_then(|v| v.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("pptx"));
                if !is_pptx {
                    return Err(invalid("unsupported document type; use .pptx"));
                }
                let meta = std::fs::metadata(&resolved)?;
                if meta.len() > MAX_PPTX_BYTES as u64 {
                    return Err(invalid(format!(
                        "PPTX is {} bytes; the limit is {MAX_PPTX_BYTES} bytes (32 MiB)",
                        meta.len()
                    )));
                }
                let bytes = std::fs::read(&resolved)?;
                check_size(&bytes)?;
                let filename = resolved
                    .file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or("deck.pptx")
                    .to_owned();
                Ok((bytes, filename))
            }
            (None, Some(hash)) => {
                if !self.store.user_owns_artifact(user_id, hash)? {
                    return Err(SeraError::Forbidden(
                        "that artifact does not belong to this account".into(),
                    ));
                }
                let stored = self.artifacts.load(hash)?;
                if !is_pptx_artifact(&stored) {
                    return Err(invalid("artifact is not a .pptx package"));
                }
                check_size(&stored.bytes)?;
                Ok((stored.bytes, stored.filename))
            }
            (Some(_), Some(_)) => Err(invalid("provide either path or artifact, not both")),
            (None, None) => Err(invalid("path or artifact is required")),
        }
    }
}

#[async_trait]
impl Tool for PptxReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "pptx_read".into(),
            description:
                "Extract full slide text, table cells, and speaker notes from a .pptx by inbox \
                 path or artifact hash, paged by slide range (up to 20 slides per call). Prefer \
                 this over pptx_inspect when reading presentation content."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the configured inbox"},
                    "artifact": {"type": "string", "description": "Artifact hash of an imported .pptx"},
                    "start_slide": {"type": "integer", "minimum": 1, "description": "First 1-based slide to read (default 1)"},
                    "end_slide": {"type": "integer", "minimum": 1, "description": "Last 1-based slide to read (inclusive; capped at 20 per call)"},
                    "max_chars": {"type": "integer", "minimum": 100, "maximum": MAX_READ_CHARS, "description": "Character budget (default 16000, max 32000)"},
                    "include_notes": {"type": "boolean", "description": "Include speaker notes (default true)"}
                },
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        reject_unknown_keys(
            &args,
            &[
                "path",
                "artifact",
                "start_slide",
                "end_slide",
                "max_chars",
                "include_notes",
            ],
        )?;
        let start_slide = match args.get("start_slide") {
            None => 1usize,
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| invalid("start_slide must be a positive integer"))?;
                if n == 0 || n > MAX_SLIDES as u64 {
                    return Err(invalid(format!("start_slide must be in 1..={MAX_SLIDES}")));
                }
                n as usize
            }
        };
        let end_slide = match args.get("end_slide") {
            None => None,
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| invalid("end_slide must be a positive integer"))?;
                if (n as usize) < start_slide || n > MAX_SLIDES as u64 {
                    return Err(invalid(format!(
                        "end_slide must be in {start_slide}..={MAX_SLIDES}"
                    )));
                }
                Some(n as usize)
            }
        };
        let max_chars = match args.get("max_chars") {
            None => DEFAULT_READ_CHARS,
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| invalid("max_chars must be an integer"))?;
                if n < 100 {
                    return Err(invalid("max_chars must be at least 100"));
                }
                (n as usize).min(MAX_READ_CHARS)
            }
        };
        let include_notes = match args.get("include_notes") {
            None => true,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| invalid("include_notes must be a boolean"))?,
        };

        let (bytes, filename) = self.resolve_bytes(&args, &context.user_id)?;
        let result = tokio::task::spawn_blocking(move || {
            read_slides(&bytes, start_slide, end_slide, max_chars, include_notes)
        })
        .await
        .map_err(|error| SeraError::Internal(format!("PPTX read task failed: {error}")))??;

        let mut content = format!(
            "filename: {}\nslide_count: {}\nslides_returned: {}..={}\nmedia_parts: {}\nhas_more: {}\n",
            filename,
            result.slide_count,
            result.start_slide,
            result.end_slide,
            result.media_parts,
            result.has_more
        );
        if result.truncated {
            content.push_str("truncated: true\n");
        }
        for s in &result.slides {
            content.push_str(&format!("\n--- slide {} ---\n", s.slide));
            if !s.text.trim().is_empty() {
                content.push_str(s.text.trim());
                content.push('\n');
            }
            if !s.notes.trim().is_empty() {
                content.push_str(&format!("speaker notes:\n{}\n", s.notes.trim()));
            }
            if s.text_chars < 40 && (s.pictures > 0 || result.media_parts > 0) {
                content.push_str(&format!(
                    "[Slide {} has little/no text layer ({} text chars, {} picture shapes); \
                     call document_index on this inbox path for OCR if it contains rendered text.]\n",
                    s.slide, s.text_chars, s.pictures
                ));
            }
        }
        let data = serde_json::to_value(&result)?;
        Ok(ToolOutput {
            content,
            data: Some(data),
            filename: Some(filename),
            ..ToolOutput::default()
        })
    }
}

/// Bounded edit of a stored or inbox package; the result is a new artifact.
pub struct PptxEditTool {
    artifacts: Arc<ArtifactStore>,
    store: Store,
    inbox: Option<PathBuf>,
}

impl PptxEditTool {
    pub fn new(artifacts: Arc<ArtifactStore>, store: Store) -> Self {
        Self {
            artifacts,
            store,
            inbox: None,
        }
    }

    pub fn with_inbox(mut self, inbox: impl Into<PathBuf>) -> Self {
        self.inbox = Some(inbox.into());
        self
    }
}

#[async_trait]
impl Tool for PptxEditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "pptx_edit".into(),
            description:
                "Apply a bounded edit to a stored or inbox .pptx and store the result as a new artifact \
                 whose source_artifact is the input (when sourced from an artifact). Operations: set_text \
                 (replace one shape's text), find_replace (text replacement across slides or a single slide), \
                 duplicate_slide, set_notes, delete_slides, and reorder_slides. Slide and shape indices are \
                 1-based and refer to the input deck; take `shape` from the index pptx_inspect lists for that \
                 slide. Every index is validated before anything is written, and an index outside the slide's \
                 shapes is rejected. Images and other media parts are preserved; hyperlinks and \
                 external links are dropped."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "artifact": {"type": "string", "description": "Artifact hash of the package to edit"},
                    "path": {"type": "string", "description": "Inbox path of the package to edit (if no artifact hash)"},
                    "edit": {
                        "type": "object",
                        "description": "Bounded edit spec; unknown fields are rejected",
                        "properties": {
                            "set_text": {
                                "type": "array",
                                "maxItems": MAX_EDIT_OPS,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "slide": {"type": "integer", "description": "1-based slide number"},
                                        "shape": {"type": "integer", "description": "1-based shape index, taken from pptx_inspect"},
                                        "text": {"type": "string", "description": "Replacement text, max 4000 characters"}
                                    },
                                    "required": ["slide", "shape", "text"],
                                    "additionalProperties": false
                                }
                            },
                            "find_replace": {
                                "type": "array",
                                "maxItems": MAX_EDIT_OPS,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "find": {"type": "string", "description": "Non-empty substring to find"},
                                        "replace": {"type": "string", "description": "Replacement text"},
                                        "slide": {"type": "integer", "description": "Optional 1-based slide number; omits to search all slides"}
                                    },
                                    "required": ["find", "replace"],
                                    "additionalProperties": false
                                }
                            },
                            "duplicate_slide": {
                                "type": "array",
                                "maxItems": MAX_EDIT_OPS,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "slide": {"type": "integer", "description": "1-based slide number to duplicate"},
                                        "insert_at": {"type": "integer", "description": "Optional 1-based position to insert the duplicate"}
                                    },
                                    "required": ["slide"],
                                    "additionalProperties": false
                                }
                            },
                            "set_notes": {
                                "type": "array",
                                "maxItems": MAX_EDIT_OPS,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "slide": {"type": "integer", "description": "1-based slide number"},
                                        "text": {"type": "string", "description": "Speaker notes text"}
                                    },
                                    "required": ["slide", "text"],
                                    "additionalProperties": false
                                }
                            },
                            "delete_slides": {
                                "type": "array",
                                "items": {"type": "integer"},
                                "description": "1-based slide numbers to delete"
                            },
                            "reorder_slides": {
                                "type": "array",
                                "items": {"type": "integer"},
                                "description": "Complete 1-based order of the surviving slides"
                            }
                        },
                        "additionalProperties": false
                    },
                    "filename": {"type": "string", "description": "Optional artifact filename ending in .pptx"}
                },
                "required": ["edit"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        reject_unknown_keys(&args, &["artifact", "path", "edit", "filename"])?;
        let (input, src_name, source_artifact) = resolve_pptx_source(
            &self.artifacts,
            &self.store,
            self.inbox.as_deref(),
            &args,
            &context.user_id,
        )?;
        let edit: PptxEdit = serde_json::from_value(
            args.get("edit")
                .cloned()
                .ok_or_else(|| invalid("edit is required"))?,
        )
        .map_err(|error| invalid(format!("invalid edit spec: {error}")))?;
        let filename = match argument(&args, "filename") {
            Some(filename) => {
                if !filename.to_ascii_lowercase().ends_with(".pptx") {
                    return Err(invalid("filename must end with .pptx"));
                }
                if filename.chars().count() > 120 {
                    return Err(invalid("filename is longer than 120 characters"));
                }
                filename.to_owned()
            }
            None => edited_filename(&src_name),
        };
        let (bytes, summary, info, stripped) = tokio::task::spawn_blocking(move || {
            let mut presentation = open(&input)?;
            let summary = apply_edit(&mut presentation, &edit)?;
            let stripped = strip_links(&mut presentation);
            let bytes = deckcraft_pptx::export(&presentation)
                .map_err(|error| SeraError::Internal(format!("cannot serialize pptx: {error}")))?;
            verify_export(&bytes)?;
            let info = inspect(&presentation);
            Ok::<_, SeraError>((bytes, summary, info, stripped))
        })
        .await
        .map_err(|error| SeraError::Internal(format!("PPTX task failed: {error}")))??;

        let stored = self.artifacts.save(
            &bytes,
            &filename,
            artifact_meta(&filename, source_artifact.clone()),
        )?;
        self.store.record_audit(
            &context.actor,
            "pptx.edited",
            Some("pptx_edit"),
            context.task_id.as_deref(),
            None,
            None,
            None,
            Some(&json!({
                "artifact_hash": stored.hash.clone(),
                "source_artifact": source_artifact,
                "slides": summary.slides,
                "set_text": summary.set_text,
                "replaced": summary.replaced,
                "duplicated": summary.duplicated,
                "notes_updated": summary.notes_updated,
                "deleted_slides": summary.deleted,
                "reordered": summary.reordered,
                "links_dropped": stripped,
                "media_parts": info.media_parts,
            })),
        )?;

        let result = json!({
            "artifact_hash": stored.hash.clone(),
            "source_artifact": source_artifact,
            "filename": stored.filename.clone(),
            "slides": summary.slides,
            "set_text": summary.set_text,
            "replaced": summary.replaced,
            "duplicated": summary.duplicated,
            "notes_updated": summary.notes_updated,
            "deleted_slides": summary.deleted,
            "reordered": summary.reordered,
            "links_dropped": stripped,
            "media_parts": info.media_parts,
        });
        Ok(ToolOutput {
            content: format!(
                "slides: {}\nset text: {}\nreplaced: {}\nduplicated: {}\nnotes updated: {}\ndeleted slides: {}\nreordered: {}\nlinks dropped: {}\nmedia parts: {}\nfilename: {}\nartifact: {}\n",
                summary.slides,
                summary.set_text,
                summary.replaced,
                summary.duplicated,
                summary.notes_updated,
                summary.deleted,
                summary.reordered,
                stripped,
                info.media_parts,
                stored.filename,
                stored.hash,
            ),
            data: Some(result),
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
    use std::io::Write;

    use super::*;
    use deckcraft_model::style::PictureFill;
    use deckcraft_model::text::{Action, Hyperlink, RunProps};
    use deckcraft_model::{LayoutType, Xfrm, defaults};

    use crate::gateway::ToolRegistry;

    /// A synthetic 1×1 RGBA PNG, so the fixture carries a real image and no
    /// borrowed asset.
    const PNG_HEX: &str = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d4944415478da63fccfc0f01f00050001ffabce36890000000049454e44ae426082";

    fn png() -> Vec<u8> {
        hex::decode(PNG_HEX).unwrap()
    }

    fn link(url: &str) -> Hyperlink {
        Hyperlink {
            action: Action::Url { url: url.into() },
            tooltip: "Synthetic link".into(),
            highlight_click: false,
            sound: None,
            stop_sound: false,
            zoom_return: None,
        }
    }

    fn text_shape(presentation: &mut Presentation, name: &str, text: &str) -> Shape {
        Shape {
            id: ShapeId(presentation.alloc_id().unwrap()),
            name: name.into(),
            xfrm: Some(Xfrm::new(80.0, 80.0, 500.0, 80.0)),
            text: Some(TextBody::from_text(text)),
            text_box: true,
            ..Default::default()
        }
    }

    /// Three slides: a titled cover with notes, a picture slide with a
    /// hyperlinked run, and a plain text slide.
    fn fixture() -> Presentation {
        let mut presentation = defaults::new_presentation(None);
        let image = presentation
            .add_media("mark.png", "image/png", png())
            .unwrap();
        {
            let id = presentation.slides[0].id;
            let slide = presentation.slide_mut(id).unwrap();
            if let Some(title) = slide.shapes.first_mut() {
                title.text = Some(TextBody::from_text("Original title"));
            }
            slide.notes = TextBody::from_text("Speaker note");
        }

        let blank = defaults::layout_of_kind(&presentation, LayoutType::Blank).unwrap();
        let mut picture_slide = defaults::new_slide(&mut presentation, blank).unwrap();
        let mut picture = Shape {
            id: ShapeId(presentation.alloc_id().unwrap()),
            name: "Mark".into(),
            xfrm: Some(Xfrm::new(80.0, 200.0, 120.0, 120.0)),
            ..Default::default()
        };
        picture.kind = ShapeKind::Picture {
            fill: PictureFill {
                media: image,
                ..Default::default()
            },
        };
        picture_slide.shapes.push(picture);
        let mut linked = text_shape(&mut presentation, "Linked", "North report");
        if let Some(body) = linked.text.as_mut() {
            body.paragraphs = vec![Paragraph {
                runs: vec![Run::with(
                    "North report",
                    RunProps {
                        link: Some(link("https://example.invalid/north")),
                        ..Default::default()
                    },
                )],
                ..Default::default()
            }];
        }
        picture_slide.shapes.push(linked);
        presentation.slides.push(Arc::new(picture_slide));

        let mut third = defaults::new_slide(&mut presentation, blank).unwrap();
        for (name, text) in [
            ("Third", "Third slide"),
            ("Alpha", "Alpha body"),
            ("Beta", "Beta body"),
        ] {
            let shape = text_shape(&mut presentation, name, text);
            third.shapes.push(shape);
        }
        presentation.slides.push(Arc::new(third));

        presentation
    }

    fn exported() -> Vec<u8> {
        deckcraft_pptx::export(&fixture()).unwrap()
    }

    #[test]
    fn slide_text_keeps_every_slide_and_its_speaker_notes() {
        let text = slide_plain_text(&exported(), 100_000).unwrap();
        assert!(
            text.contains("--- slide 1 ---") && text.contains("--- slide 3 ---"),
            "{text}"
        );
        assert!(text.contains("speaker notes:\nSpeaker note"), "{text}");
        assert!(
            text.contains("North report") && text.contains("Alpha body"),
            "{text}"
        );
        // The character budget stops the walk with a marker, not a panic.
        let short = slide_plain_text(&exported(), 10).unwrap();
        assert!(short.contains("[more slides not shown"), "{short}");
        assert!(slide_plain_text(b"not a package", 100).is_err());
    }

    fn parts(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut out = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            out.push((name, data));
        }
        out
    }

    fn context() -> ToolContext {
        ToolContext {
            user_id: crate::store::ADMIN_USER_ID.to_owned(),
            actor: "owner".into(),
            bot: "maker".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["pptx_import", "pptx_inspect", "pptx_edit"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            require_approval: HashSet::new(),
        }
    }

    struct Harness {
        dir: tempfile::TempDir,
        inbox: PathBuf,
        artifacts: Arc<ArtifactStore>,
        store: Store,
    }

    fn harness() -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let artifacts = Arc::new(ArtifactStore::new(dir.path().join("artifacts")).unwrap());
        let store = Store::open_in_memory(384).unwrap();
        Harness {
            dir,
            inbox,
            artifacts,
            store,
        }
    }

    fn import_tool(harness: &Harness) -> PptxImportTool {
        PptxImportTool::new(
            harness.artifacts.clone(),
            harness.store.clone(),
            &harness.inbox,
        )
        .unwrap()
    }

    async fn imported(harness: &Harness, name: &str, bytes: &[u8]) -> String {
        let owner = harness.inbox.join(crate::store::ADMIN_USER_ID);
        std::fs::create_dir_all(&owner).unwrap();
        std::fs::write(owner.join(name), bytes).unwrap();
        let output = import_tool(harness)
            .execute(
                json!({"path": format!("{}/{name}", crate::store::ADMIN_USER_ID)}),
                &context(),
            )
            .await
            .unwrap();
        let hash = output.artifact_hash.unwrap();
        harness
            .store
            .record_conversation_artifact(
                crate::store::ADMIN_USER_ID,
                "conv-test",
                None,
                "pptx_import",
                &hash,
                name,
                Some(name),
            )
            .unwrap();
        hash
    }

    fn slide_text(presentation: &Presentation) -> String {
        presentation
            .slides
            .iter()
            .flat_map(|slide| slide.shapes.iter())
            .filter_map(|shape| shape.text.as_ref())
            .map(|body| body.text())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The text of every shape on one slide (1-based), in shape order.
    fn texts_on(presentation: &Presentation, slide: usize) -> Vec<String> {
        slide
            .checked_sub(1)
            .and_then(|index| presentation.slides.get(index))
            .map(|slide| {
                slide
                    .shapes
                    .iter()
                    .filter_map(|shape| shape.text.as_ref())
                    .map(|body| body.text())
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn inspect_data(harness: &Harness, source: &str) -> serde_json::Value {
        PptxInspectTool::new(harness.artifacts.clone(), harness.store.clone())
            .execute(json!({"artifact": source}), &context())
            .await
            .unwrap()
            .data
            .unwrap()
    }

    fn stored_count(harness: &Harness) -> usize {
        std::fs::read_dir(harness.dir.path().join("artifacts"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .count()
    }

    /// The defect this guards: `inspect` must publish the addressing `set_text`
    /// consumes, so an edit is never a guess.
    #[tokio::test]
    async fn inspect_indices_address_the_shapes_edit_changes() {
        let harness = harness();
        let source = imported(&harness, "deck.pptx", &exported()).await;

        let report = PptxInspectTool::new(harness.artifacts.clone(), harness.store.clone())
            .execute(json!({"artifact": source}), &context())
            .await
            .unwrap();
        let content = report.content.clone();
        let data = report.data.unwrap();

        let slide = &data["slides"][2];
        assert_eq!(slide["slide"], 3);
        assert_eq!(slide["shapes"], 3);
        assert_eq!(slide["truncated"], false);
        let listed = slide["shape_list"].as_array().unwrap();
        assert_eq!(listed.len(), 3);

        // Find the shape by its text, exactly as a model would, and take the
        // index the listing reports for it.
        let target = listed
            .iter()
            .find(|shape| shape["text"] == "Beta body")
            .expect("Beta body is listed");
        assert_eq!(target["kind"], "text");
        assert_eq!(target["chars"], 9);
        assert_eq!(target["has_image"], false);
        let index = target["index"].as_u64().unwrap();
        assert_eq!(index, 3, "depth-first order: Third, Alpha, Beta");

        // The content string the model reads carries the same index and text.
        assert!(
            content.contains("shape 3: text (9 chars) \"Beta body\""),
            "{content}"
        );

        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        let edited = edit
            .execute(
                json!({
                    "artifact": source,
                    "edit": {"set_text": [{"slide": 3, "shape": index, "text": "Beta body edited"}]}
                }),
                &context(),
            )
            .await
            .unwrap();

        let stored = harness
            .artifacts
            .load(edited.artifact_hash.as_ref().unwrap())
            .unwrap();
        let reopened = deckcraft_pptx::import(&stored.bytes).unwrap();
        assert_eq!(
            texts_on(&reopened, 3),
            vec!["Third slide", "Alpha body", "Beta body edited"],
            "only the addressed shape changed"
        );
        // Nothing on the other slides moved.
        assert_eq!(
            texts_on(&reopened, 1).first().map(String::as_str),
            Some("Original title")
        );
        assert_eq!(texts_on(&reopened, 2), vec!["North report"]);
    }

    #[tokio::test]
    async fn rejects_a_shape_index_beyond_the_slide() {
        let harness = harness();
        let source = imported(&harness, "deck.pptx", &exported()).await;
        let data = inspect_data(&harness, &source).await;
        let count = data["slides"][2]["shapes"].as_u64().unwrap();
        assert_eq!(count, 3);

        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        for shape in [0u64, count + 1, count + 99] {
            let error = edit
                .execute(
                    json!({
                        "artifact": source,
                        "edit": {"set_text": [{"slide": 3, "shape": shape, "text": "x"}]}
                    }),
                    &context(),
                )
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("shape"), "shape {shape}: {error}");
        }
        // A rejected edit stores nothing.
        assert_eq!(stored_count(&harness), 1);
    }

    /// The listing is capped; the addressing is not. A shape past the cap is
    /// still addressable by its real index, and the flag says the list is short.
    #[tokio::test]
    async fn a_capped_shape_list_still_addresses_every_shape() {
        let mut presentation = defaults::new_presentation(None);
        let blank = defaults::layout_of_kind(&presentation, LayoutType::Blank).unwrap();
        let mut slide = defaults::new_slide(&mut presentation, blank).unwrap();
        for index in 1..=MAX_LISTED_SHAPES + 1 {
            let shape = text_shape(
                &mut presentation,
                &format!("S{index}"),
                &format!("Shape {index}"),
            );
            slide.shapes.push(shape);
        }
        presentation.slides.push(Arc::new(slide));
        let bytes = deckcraft_pptx::export(&presentation).unwrap();

        let harness = harness();
        let source = imported(&harness, "big.pptx", &bytes).await;
        let data = inspect_data(&harness, &source).await;
        let slide_info = &data["slides"][1];
        assert_eq!(slide_info["shapes"], MAX_LISTED_SHAPES + 1);
        assert_eq!(
            slide_info["shape_list"].as_array().unwrap().len(),
            MAX_LISTED_SHAPES
        );
        assert_eq!(slide_info["truncated"], true);
        assert_eq!(data["truncated"], true);

        let report = PptxInspectTool::new(harness.artifacts.clone(), harness.store.clone())
            .execute(json!({"artifact": source}), &context())
            .await
            .unwrap();
        assert!(
            report.content.contains("more shape(s) not listed"),
            "{}",
            report.content
        );

        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        let edited = edit
            .execute(
                json!({
                    "artifact": source,
                    "edit": {"set_text": [{"slide": 2, "shape": MAX_LISTED_SHAPES + 1, "text": "Last shape edited"}]}
                }),
                &context(),
            )
            .await
            .unwrap();
        let stored = harness
            .artifacts
            .load(edited.artifact_hash.as_ref().unwrap())
            .unwrap();
        let reopened = deckcraft_pptx::import(&stored.bytes).unwrap();
        let texts = texts_on(&reopened, 2);
        assert_eq!(texts.len(), MAX_LISTED_SHAPES + 1);
        assert_eq!(texts.last().map(String::as_str), Some("Last shape edited"));
        assert_eq!(texts.first().map(String::as_str), Some("Shape 1"));
    }

    #[tokio::test]
    async fn exports_an_imported_deck_to_pdf() {
        let harness = harness();
        let source = imported(&harness, "owner.pptx", &exported()).await;
        let tool = PptxPdfTool::new(
            harness.artifacts.clone(),
            harness.store.clone(),
            &harness.inbox,
        )
        .unwrap();
        let output = tool
            .execute(json!({"artifact": source}), &context())
            .await
            .expect("the deck converts");
        let hash = output.artifact_hash.expect("a PDF artifact hash");
        let stored = harness.artifacts.load(&hash).expect("the PDF artifact");
        assert!(stored.bytes.starts_with(b"%PDF"), "the result is a PDF");
        assert!(stored.filename.ends_with(".pdf"));
        assert_eq!(
            stored.meta.source_artifact.as_deref(),
            Some(source.as_str())
        );
    }

    #[tokio::test]
    async fn imported_deck_keeps_its_image_across_an_edit() {
        let harness = harness();
        let source = imported(&harness, "deck.pptx", &exported()).await;

        let inspect_tool = PptxInspectTool::new(harness.artifacts.clone(), harness.store.clone());
        let report = inspect_tool
            .execute(json!({"artifact": source}), &context())
            .await
            .unwrap();
        let data = report.data.unwrap();
        assert_eq!(data["slide_count"], 3);
        assert_eq!(data["media_parts"], 1);
        assert_eq!(data["has_notes"], true);
        assert_eq!(data["has_links"], true);
        assert_eq!(data["slides"][0]["title"], "Original title");

        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        let edited = edit
            .execute(
                json!({
                    "artifact": source,
                    "edit": {"set_text": [{"slide": 1, "shape": 1, "text": "Changed title"}]}
                }),
                &context(),
            )
            .await
            .unwrap();
        let edited_hash = edited.artifact_hash.clone().unwrap();
        assert_ne!(edited_hash, source);
        assert_eq!(edited.data.as_ref().unwrap()["media_parts"], 1);

        let stored = harness.artifacts.load(&edited_hash).unwrap();
        assert_eq!(
            stored.meta.source_artifact.as_deref(),
            Some(source.as_str()),
            "an edit records the artifact it came from"
        );

        // The owner's image part survived byte for byte.
        let parts = parts(&stored.bytes);
        let image = parts
            .iter()
            .find(|(name, _)| name.starts_with("ppt/media/") && name.ends_with(".png"))
            .expect("image part survived the edit");
        assert_eq!(image.1, png());

        // Text changed, the picture is still a picture, and a second import
        // still finds the image.
        let reopened = deckcraft_pptx::import(&stored.bytes).unwrap();
        let text = slide_text(&reopened);
        assert!(text.contains("Changed title"), "{text}");
        assert!(!text.contains("Original title"), "{text}");
        assert!(
            reopened
                .media
                .iter()
                .any(|media| media.data.as_slice() == png().as_slice())
        );
        let pictures = reopened
            .slides
            .iter()
            .flat_map(|slide| slide.shapes.iter())
            .filter(|shape| matches!(&shape.kind, ShapeKind::Picture { .. }))
            .count();
        assert_eq!(pictures, 1);
        assert!(
            reopened.slides.iter().any(|slide| !slide.notes.is_empty()),
            "speaker notes survived the edit"
        );
    }

    #[tokio::test]
    async fn edit_drops_hyperlinks_and_external_relationships() {
        let harness = harness();
        let source = imported(&harness, "deck.pptx", &exported()).await;
        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        let edited = edit
            .execute(
                json!({
                    "artifact": source,
                    "edit": {"set_text": [{"slide": 2, "shape": 2, "text": "Plain report"}]}
                }),
                &context(),
            )
            .await
            .unwrap();
        assert_eq!(edited.data.as_ref().unwrap()["links_dropped"], 1);

        let stored = harness
            .artifacts
            .load(edited.artifact_hash.as_ref().unwrap())
            .unwrap();
        for (name, data) in parts(&stored.bytes) {
            let xml = String::from_utf8_lossy(&data);
            for forbidden in [
                "hlinkClick",
                "hlinkHover",
                "TargetMode=\"External\"",
                "example.invalid",
            ] {
                assert!(!xml.contains(forbidden), "{name} contains {forbidden}");
            }
        }
        let reopened = deckcraft_pptx::import(&stored.bytes).unwrap();
        let links = reopened
            .slides
            .iter()
            .flat_map(|slide| slide.shapes.iter())
            .flat_map(|shape| shape.text.iter())
            .flat_map(|body| body.paragraphs.iter())
            .flat_map(|paragraph| paragraph.runs.iter())
            .filter(|run| run.props.link.is_some() || run.props.hover.is_some())
            .count();
        assert_eq!(links, 0);
        assert!(slide_text(&reopened).contains("Plain report"));
    }

    #[tokio::test]
    async fn deletes_and_reorders_slides() {
        let harness = harness();
        let source = imported(&harness, "deck.pptx", &exported()).await;
        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        let edited = edit
            .execute(
                json!({
                    "artifact": source,
                    "edit": {"delete_slides": [3], "reorder_slides": [2, 1]}
                }),
                &context(),
            )
            .await
            .unwrap();
        let data = edited.data.unwrap();
        assert_eq!(data["slides"], 2);
        assert_eq!(data["deleted_slides"], 1);
        assert_eq!(data["reordered"], true);

        let stored = harness
            .artifacts
            .load(edited.artifact_hash.as_ref().unwrap())
            .unwrap();
        let reopened = deckcraft_pptx::import(&stored.bytes).unwrap();
        assert_eq!(reopened.slides.len(), 2);
        assert!(
            matches!(
                &reopened.slides[0].shapes[0].kind,
                ShapeKind::Picture { .. }
            ),
            "the picture slide moved first"
        );
        assert!(slide_text(&reopened).contains("Original title"));
        assert!(!slide_text(&reopened).contains("Third slide"));
    }

    #[tokio::test]
    async fn rejects_invalid_edits() {
        let harness = harness();
        let source = imported(&harness, "deck.pptx", &exported()).await;
        let edit = PptxEditTool::new(harness.artifacts.clone(), harness.store.clone());
        let cases = [
            json!({"edit": {}}),
            json!({"edit": {"set_text": [{"slide": 9, "shape": 1, "text": "x"}]}}),
            json!({"edit": {"set_text": [{"slide": 1, "shape": 99, "text": "x"}]}}),
            json!({"edit": {"set_text": [{"slide": 2, "shape": 1, "text": "x"}]}}),
            json!({"edit": {"set_text": [{"slide": 0, "shape": 1, "text": "x"}]}}),
            json!({"edit": {"set_text": [{"slide": 1, "shape": 1, "text": "x".repeat(MAX_TEXT_CHARS + 1)}]}}),
            json!({"edit": {"delete_slides": [1, 2, 3]}}),
            json!({"edit": {"delete_slides": [1, 1]}}),
            json!({"edit": {"reorder_slides": [1]}}),
            json!({"edit": {"reorder_slides": [1, 1, 2]}}),
            json!({"edit": {"reorder_slides": [1, 2, 3, 4]}}),
            json!({"edit": {"set_text": [], "unknown": true}}),
            json!({"edit": {"set_text": [{"slide": 1, "shape": 1, "text": "x", "extra": 1}]}}),
        ];
        for case in cases {
            let mut args = case;
            args["artifact"] = json!(source.clone());
            assert!(
                edit.execute(args.clone(), &context()).await.is_err(),
                "accepted {args}"
            );
        }
        // A rejected edit stores nothing: the store still holds only the import.
        let stored = std::fs::read_dir(harness.dir.path().join("artifacts"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .count();
        assert_eq!(stored, 1);
    }

    #[test]
    fn rejects_encrypted_macro_and_oversized_packages() {
        // A compound file carrying an encryption stream.
        let mut encrypted = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        encrypted.resize(512, 0);
        for unit in "EncryptedPackage".encode_utf16() {
            encrypted.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(deckcraft_pptx::is_encrypted(&encrypted));
        assert!(preflight(&encrypted).is_err());

        // The same package with a VBA project added.
        let source = exported();
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in parts(&source) {
            writer.start_file(name, options).unwrap();
            writer.write_all(&data).unwrap();
        }
        writer.start_file("ppt/vbaProject.bin", options).unwrap();
        writer.write_all(b"synthetic macro bytes").unwrap();
        let with_macro = writer.finish().unwrap().into_inner();
        assert!(deckcraft_pptx::sniff(&with_macro));
        let error = preflight(&with_macro).unwrap_err().to_string();
        assert!(error.contains("VBA"), "{error}");

        // An oversized input is refused before anything is opened.
        assert!(preflight(&vec![0u8; MAX_PPTX_BYTES + 1]).is_err());

        // Too many slides.
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file("[Content_Types].xml", options).unwrap();
        writer.write_all(b"<Types/>").unwrap();
        for index in 1..=MAX_SLIDES + 1 {
            writer
                .start_file(format!("ppt/slides/slide{index}.xml"), options)
                .unwrap();
            writer.write_all(b"<p:sld/>").unwrap();
        }
        let too_many = writer.finish().unwrap().into_inner();
        let error = preflight(&too_many).unwrap_err().to_string();
        assert!(error.contains("slides"), "{error}");
    }

    #[tokio::test]
    async fn rejects_paths_outside_the_inbox() {
        let harness = harness();
        let tool = import_tool(&harness);
        let owner = harness.inbox.join(crate::store::ADMIN_USER_ID);
        std::fs::create_dir_all(&owner).unwrap();
        std::fs::write(owner.join("deck.pptx"), exported()).unwrap();
        std::fs::write(owner.join("deck.txt"), b"not a deck").unwrap();
        let prefixed = |name: &str| format!("{}/{name}", crate::store::ADMIN_USER_ID);
        // A real package one level above the inbox, reachable by traversal.
        let outside = harness.inbox.parent().unwrap().join("outside.pptx");
        std::fs::write(&outside, exported()).unwrap();

        for args in [
            json!({"path": "../outside.pptx"}),
            json!({"path": outside.to_string_lossy().to_string()}),
            json!({"path": "C:outside.pptx"}),
            json!({"path": prefixed("deck.txt")}),
            json!({"path": prefixed("missing.pptx")}),
            json!({"path": prefixed("deck.pptx"), "artifact": "0".repeat(64)}),
            json!({}),
            json!({"path": prefixed("deck.pptx"), "extra": true}),
            // Another user's folder, by name, is not found.
            json!({"path": "bob/deck.pptx"}),
        ] {
            assert!(
                tool.execute(args.clone(), &context()).await.is_err(),
                "accepted {args}"
            );
        }
        // The same file inside the user's inbox area is accepted.
        assert!(
            tool.execute(json!({"path": prefixed("deck.pptx")}), &context())
                .await
                .is_ok()
        );
    }

    #[test]
    fn registers_its_three_tools() {
        let harness = harness();
        let mut registry = ToolRegistry::default();
        crate::tools::register_pptx_tools(
            &mut registry,
            harness.artifacts.clone(),
            harness.store.clone(),
            harness.inbox.clone(),
        )
        .unwrap();
        for name in [
            "pptx_import",
            "pptx_inspect",
            "pptx_read",
            "pptx_edit",
            "pptx_pdf",
        ] {
            assert!(registry.is_registered(name), "{name} is not registered");
        }
    }

    #[test]
    fn extract_slide_pages_includes_table_text_and_xml_fallback() {
        use deckcraft_model::Table;
        use deckcraft_model::table::{Cell, Row};
        let mut pres = fixture();
        let blank = defaults::layout_of_kind(&pres, LayoutType::Blank).unwrap();
        let mut table_slide = defaults::new_slide(&mut pres, blank).unwrap();
        let table = Table {
            cols: vec![120.0, 120.0],
            rows: vec![Row {
                height: 30.0,
                cells: vec![Cell::new("Region"), Cell::new("Italy 2026")],
            }],
            ..Default::default()
        };
        let mut tbl_shape = Shape {
            id: ShapeId(pres.alloc_id().unwrap()),
            name: "SummaryTable".into(),
            xfrm: Some(Xfrm::new(40.0, 40.0, 300.0, 120.0)),
            ..Default::default()
        };
        tbl_shape.kind = ShapeKind::Table(table);
        table_slide.shapes.push(tbl_shape);
        pres.slides.push(Arc::new(table_slide));

        let bytes = deckcraft_pptx::export(&pres).unwrap();
        let pages = extract_slide_pages(&bytes).unwrap();
        assert_eq!(pages.len(), 4);
        assert!(pages[3].1.contains("Region | Italy 2026"), "{}", pages[3].1);
        let plain = slide_plain_text(&bytes, 100_000).unwrap();
        assert!(plain.contains("Region | Italy 2026"), "{plain}");
        // Direct XML helper unescapes entities safely.
        let xml = r#"<a:p><a:r><a:t>Paris &amp; Milan</a:t></a:r></a:p>"#;
        assert_eq!(extract_xml_text_runs(xml), "Paris & Milan");
    }

    #[test]
    fn extract_slide_images_orders_substantial_and_falls_back_to_small() {
        let images = extract_slide_images(&exported(), 4, 1_024 * 1_024);
        // The fixture carries a tiny 1x1 PNG (< 2 KiB), so fallback returns it with slide index & mime.
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1, "image/png");
    }

    #[tokio::test]
    async fn pptx_read_tool_reads_by_inbox_path_and_artifact_with_range_and_bounds() {
        let harness = harness();
        let owner = harness.inbox.join(crate::store::ADMIN_USER_ID);
        std::fs::create_dir_all(&owner).unwrap();
        std::fs::write(owner.join("deck.pptx"), exported()).unwrap();
        let hash = imported(&harness, "imported.pptx", &exported()).await;

        let tool = PptxReadTool::new(
            harness.artifacts.clone(),
            harness.store.clone(),
            &harness.inbox,
        )
        .unwrap();
        // Read slide 2..=3 from inbox path directly without requiring pptx_import first.
        let rel = format!("{}/deck.pptx", crate::store::ADMIN_USER_ID);
        let out = tool
            .execute(
                json!({"path": rel, "start_slide": 2, "end_slide": 3}),
                &context(),
            )
            .await
            .unwrap();
        let data = out.data.unwrap();
        assert_eq!(data["slide_count"], 3);
        assert_eq!(data["start_slide"], 2);
        assert_eq!(data["end_slide"], 3);
        assert!(out.content.contains("North report"), "{}", out.content);
        assert!(out.content.contains("Alpha body"), "{}", out.content);
        assert!(!out.content.contains("Original title"), "{}", out.content);

        // Read by artifact hash without notes and assert notes omitted.
        let out2 = tool
            .execute(
                json!({"artifact": hash, "start_slide": 1, "end_slide": 1, "include_notes": false}),
                &context(),
            )
            .await
            .unwrap();
        assert!(out2.content.contains("Original title"));
        assert!(!out2.content.contains("Speaker note"));
        assert_eq!(out2.data.unwrap()["has_more"], true);

        // Traversal outside own inbox is rejected.
        assert!(
            tool.execute(json!({"path": "../secret.pptx"}), &context())
                .await
                .is_err()
        );
    }

    #[test]
    fn export_check_refuses_an_external_relationship() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("_rels/.rels", options).unwrap();
        writer
            .write_all(
                br#"<Relationships><Relationship Id="rId1" Type="hyperlink" Target="https://example.invalid" TargetMode="External"/></Relationships>"#,
            )
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert!(verify_export(&bytes).is_err());
    }

    #[tokio::test]
    async fn edit_supports_find_replace_duplicate_notes_and_inbox_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory(384).unwrap();
        let artifacts = Arc::new(ArtifactStore::new(dir.path().join("artifacts")).unwrap());
        let inbox = dir.path().join("inbox");
        let user_inbox = inbox.join(crate::store::ADMIN_USER_ID);
        std::fs::create_dir_all(&user_inbox).unwrap();

        let bytes = exported();
        std::fs::write(user_inbox.join("deck.pptx"), &bytes).unwrap();

        let tool = PptxEditTool::new(artifacts.clone(), store.clone()).with_inbox(inbox);
        let out = tool
            .execute(
                json!({
                    "path": format!("{}/deck.pptx", crate::store::ADMIN_USER_ID),
                    "edit": {
                        "find_replace": [{"find": "Original", "replace": "Updated"}],
                        "duplicate_slide": [{"slide": 1}],
                        "set_notes": [{"slide": 1, "text": "New presenter notes"}]
                    }
                }),
                &context(),
            )
            .await
            .unwrap();
        let hash = out.artifact_hash.unwrap();
        let edited = artifacts.load(&hash).unwrap();
        let info = summarize(&edited.bytes).unwrap();
        assert_eq!(info.slide_count, 4);
        let read = read_slides(&edited.bytes, 1, None, 10_000, true).unwrap();
        assert!(read.slides[0].text.contains("Updated"));
        assert!(read.slides[0].notes.contains("New presenter notes"));
    }
}
