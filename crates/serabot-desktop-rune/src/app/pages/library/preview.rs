//! What a file looks like before it is opened. Fetching and decoding happen
//! off the UI thread; drawing only reads.

use std::collections::HashMap;

use base64::Engine as _;
use rune::{Align, El, ImageCache, Pixels, SurfaceFit, col, el, row, text};
use rune_kit::{Kit, Markdown, ScrollBar as _};
use serabot_desktop::ApiClient;
use serabot_desktop::preview::{DocBlockVisual, PreviewVisual, SheetVisual, SlideVisual};

use super::data::waker;
use crate::app::{theme, widgets};

const MAX_TEXT: usize = 32_000;
const MAX_CSV_ROWS: usize = 200;
const MAX_COLS: usize = 30;
const CELL: f32 = 112.0;

pub enum Visual {
    None,
    Image(Pixels),
    Docx(Vec<DocBlockVisual>, HashMap<usize, Pixels>),
    Slides(Vec<SlideVisual>, HashMap<(usize, usize), Pixels>),
    Sheets(Vec<SheetVisual>),
    /// Page number and its text.
    Pages(Vec<(u64, String)>),
    Markdown(String),
    Table(Vec<Vec<String>>, bool),
}

pub struct Doc {
    pub text: String,
    pub truncated: bool,
    pub visual: Visual,
}

/// What a file is, by name and type.
pub fn is_image(mime: Option<&str>, extension: &str) -> bool {
    match mime.filter(|m| !m.is_empty()) {
        Some(mime) => mime.starts_with("image/"),
        None => matches!(
            extension,
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg"
        ),
    }
}

pub fn is_previewable(mime: Option<&str>, extension: &str) -> bool {
    is_image(mime, extension)
        || mime == Some("application/pdf")
        || matches!(
            extension,
            "pdf" | "pptx" | "xlsx" | "xlsm" | "docx" | "md" | "markdown" | "txt" | "csv"
        )
}

/// Decodes a picture, scaled to fit `size`. Call off the UI thread.
pub fn decode(bytes: Vec<u8>, size: [f32; 2]) -> Option<Pixels> {
    let cache = ImageCache::new(waker());
    let image = cache.load_resized(bytes, size, 1.0, SurfaceFit::Fit);
    image.wait().ok()?;
    Some(image.pixels().clone())
}

fn data_url_pixels(url: &str, size: [f32; 2]) -> Option<Pixels> {
    let (head, body) = url.split_once(',')?;
    if !head.starts_with("data:image/") || !head.ends_with(";base64") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .ok()?;
    decode(bytes, size)
}

/// The picture the server renders for an artifact, if it has one.
pub fn image_bytes(client: &ApiClient, hash: &str) -> Option<Vec<u8>> {
    let preview = client.artifact_preview(hash).ok().flatten()?;
    let encoded = preview.image_b64.as_deref()?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()
}

/// The full-size picture of an image file.
pub fn full_image(client: &ApiClient, hash: &str) -> Result<Pixels, String> {
    let bytes = match image_bytes(client, hash) {
        Some(bytes) => Some(bytes),
        None => client
            .library_thumbnail(hash, 1024)
            .map_err(|e| e.to_string())?
            .map(|(_, bytes)| bytes),
    };
    bytes
        .and_then(|bytes| decode(bytes, [2400.0, 2400.0]))
        .ok_or_else(|| "Could not load an image preview. Open the file to view it.".to_owned())
}

fn cap(mut value: String, truncated: &mut bool) -> String {
    if value.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
        *truncated = true;
    }
    value
}

/// Loads the preview of one file.
pub fn load(client: &ApiClient, hash: &str, extension: &str, image: bool) -> Result<Doc, String> {
    if image {
        return Ok(Doc {
            text: String::new(),
            truncated: false,
            visual: Visual::Image(full_image(client, hash)?),
        });
    }
    let preview = client
        .artifact_preview(hash)
        .map_err(|e| format!("Preview failed: {e}"))?;
    let (mut raw, mut truncated, visual) = match preview {
        Some(p) => (p.text.unwrap_or_default(), p.truncated, Some(p.visual)),
        None => (String::new(), false, None),
    };
    let mut visual = match visual {
        Some(PreviewVisual::Docx { blocks }) => {
            let pictures = blocks
                .iter()
                .enumerate()
                .filter_map(|(i, block)| match block {
                    DocBlockVisual::Image { data_url, .. } => {
                        data_url_pixels(data_url, [1200.0, 900.0]).map(|p| (i, p))
                    }
                    _ => None,
                })
                .collect();
            Visual::Docx(blocks, pictures)
        }
        Some(PreviewVisual::Pptx { slides, .. }) => {
            let mut pictures = HashMap::new();
            for (s, slide) in slides.iter().enumerate() {
                for (i, shape) in slide.shapes.iter().enumerate() {
                    if let Some(p) = shape
                        .image_data_url
                        .as_deref()
                        .and_then(|url| data_url_pixels(url, [1200.0, 900.0]))
                    {
                        pictures.insert((s, i), p);
                    }
                }
            }
            Visual::Slides(slides, pictures)
        }
        Some(PreviewVisual::Xlsx { sheets }) => Visual::Sheets(sheets),
        Some(PreviewVisual::Pdf { pages, .. }) => {
            Visual::Pages(pages.into_iter().map(|p| (p.page, p.text)).collect())
        }
        Some(PreviewVisual::Markdown { markdown }) => Visual::Markdown(markdown),
        _ => Visual::None,
    };
    if matches!(visual, Visual::None) && matches!(extension, "pptx" | "xlsx" | "xlsm") {
        let kind = if extension == "pptx" { "pptx" } else { "xlsx" };
        if let Some(doc) = client
            .library_preview_doc(hash, kind)
            .map_err(|e| format!("Preview failed: {e}"))?
        {
            truncated |= doc.truncated;
            if kind == "pptx" {
                let slides = doc
                    .slides
                    .into_iter()
                    .map(|s| SlideVisual {
                        slide: s.index,
                        title: s.title,
                        text: s.text,
                        width_pt: 960.0,
                        height_pt: 540.0,
                        background_hex: None,
                        shapes: Vec::new(),
                    })
                    .collect();
                visual = Visual::Slides(slides, HashMap::new());
            } else {
                let sheets = doc
                    .sheets
                    .into_iter()
                    .map(|s| SheetVisual {
                        name: s.name,
                        range: String::new(),
                        rows: s.rows,
                        truncated: doc.truncated,
                    })
                    .collect();
                visual = Visual::Sheets(sheets);
            }
        }
    }
    raw = cap(raw, &mut truncated);
    if matches!(visual, Visual::None) && !raw.is_empty() {
        if matches!(extension, "md" | "markdown") {
            visual = Visual::Markdown(raw.clone());
        } else if extension == "csv" {
            let (rows, more) = parse_csv_rows(&raw, MAX_CSV_ROWS, MAX_COLS);
            visual = Visual::Table(rows, more);
        }
    }
    if matches!(visual, Visual::None) && raw.is_empty() {
        return Err("No preview for this file yet. Open it to see the full file.".to_owned());
    }
    Ok(Doc {
        text: raw,
        truncated,
        visual,
    })
}

/// Splits CSV text into rows. Quotes and doubled quotes are honoured.
pub fn parse_csv_rows(raw: &str, max_rows: usize, max_cols: usize) -> (Vec<Vec<String>>, bool) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = raw.chars().peekable();
    let mut truncated = false;
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    cell.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                _ => cell.push(c),
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => {
                if row.len() < max_cols {
                    row.push(std::mem::take(&mut cell));
                } else {
                    cell.clear();
                    truncated = true;
                }
            }
            '\r' => {}
            '\n' => {
                if rows.is_empty() && row.is_empty() && cell.is_empty() {
                    continue;
                }
                if row.len() < max_cols {
                    row.push(std::mem::take(&mut cell));
                } else {
                    cell.clear();
                    truncated = true;
                }
                rows.push(std::mem::take(&mut row));
                if rows.len() >= max_rows {
                    truncated |= chars.peek().is_some();
                    return (rows, truncated);
                }
            }
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        if row.len() < max_cols {
            row.push(cell);
        } else {
            truncated = true;
        }
        rows.push(row);
    }
    (rows, truncated)
}

/// Spreadsheet column letters: 0 is A, 26 is AA.
pub fn column_letters(mut index: usize) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

fn is_number(value: &str) -> bool {
    let v = value.trim().trim_end_matches('%').replace([',', ' '], "");
    !v.is_empty() && v.parse::<f64>().is_ok()
}

fn cell(k: &Kit, value: &str, strong: bool, right: bool) -> El {
    let mut body = row()
        .w(CELL)
        .h(28.0)
        .items_center()
        .px(8.0)
        .border(0.5, k.c.border_weak);
    if right {
        body = body.justify_end();
    }
    body.child(
        text(value.to_owned())
            .font(if strong {
                k.ty.small_medium
            } else {
                k.ty.small
            })
            .color(k.c.text_base)
            .truncate()
            .min_w(0.0),
    )
}

/// Rows with the first one as header. `lettered` adds A, B, C and row numbers.
fn grid(k: &Kit, rows: &[Vec<String>], lettered: bool) -> El {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0).min(MAX_COLS);
    let number = |n: String| {
        row()
            .w(44.0)
            .h(28.0)
            .items_center()
            .justify_end()
            .px(8.0)
            .child(text(n).font(k.ty.small).color(k.c.text_muted))
    };
    let mut table = col();
    if lettered {
        let mut head = row().child(number(String::new()));
        for c in 0..columns {
            head = head.child(cell(k, &column_letters(c), false, false).fill(k.c.layer_01));
        }
        table = table.child(head);
    }
    for (r, values) in rows.iter().take(MAX_CSV_ROWS).enumerate() {
        let mut line = row();
        if lettered {
            line = line.child(number((r + 1).to_string()));
        }
        for c in 0..columns {
            let value = values.get(c).map_or("", String::as_str);
            line = line.child(cell(k, value, r == 0, r > 0 && is_number(value)));
        }
        table = table.child(line);
    }
    col().w_full().scroll_x().child(table)
}

fn mono(value: &str, k: &Kit) -> El {
    text(value.to_owned())
        .font(k.ty.mono)
        .color(k.c.text_base)
        .wrap()
        .w_full()
}

fn scrolled(k: &Kit, key: &str, height: f32, content: El) -> El {
    col()
        .w_full()
        .h(height)
        .child(widgets::scroll(k, key, content))
}

fn picture(pixels: &Pixels, max_w: f32) -> El {
    let (pw, ph) = pixels.size();
    let (w, h) = (pw as f32, ph as f32);
    let scale = (max_w / w.max(1.0)).min(1.0);
    el().pixels_fit(pixels, SurfaceFit::Fit)
        .w(w * scale)
        .h(h * scale)
}

fn document(k: &Kit, blocks: &[DocBlockVisual], pictures: &HashMap<usize, Pixels>) -> El {
    let mut page = col().w_full().gap(8.0).px(4.0);
    for (i, block) in blocks.iter().enumerate() {
        let line = |value: &str| {
            text(value.to_owned())
                .font(k.ty.body)
                .color(k.c.text_base)
                .wrap()
        };
        page = page.child(match block {
            DocBlockVisual::Heading { level, text: value } => line(value)
                .font(if *level <= 1 {
                    theme::SECTION_TITLE
                } else {
                    k.ty.body_medium
                })
                .role("heading"),
            DocBlockVisual::Paragraph { text: value } => line(value),
            DocBlockVisual::ListItem {
                text: value,
                ordered,
            } => row()
                .w_full()
                .gap(8.0)
                .child(line(if *ordered { "-" } else { "•" }))
                .child(line(value).grow(1.0).min_w(0.0)),
            DocBlockVisual::Table { rows } => grid(k, rows, false),
            DocBlockVisual::Image { alt, .. } => match pictures.get(&i) {
                Some(pixels) => picture(pixels, 560.0).label(alt.clone().unwrap_or_default()),
                None => widgets::muted(k, "Picture not shown. Open the file to see it."),
            },
        });
    }
    page
}

fn hex(value: Option<&str>) -> Option<rune::Color> {
    value.and_then(rune::color::hex)
}

/// One slide drawn at `width` points.
pub fn slide(
    k: &Kit,
    slide: &SlideVisual,
    index: usize,
    pictures: &HashMap<(usize, usize), Pixels>,
    width: f32,
) -> El {
    let slide_w = slide.width_pt.max(1.0) as f32;
    let scale = width / slide_w;
    let height = slide.height_pt.max(1.0) as f32 * scale;
    let background = hex(slide.background_hex.as_deref());
    let ink = background.map_or(k.c.text_base, |_| rune::Color::BLACK);
    let mut frame = el()
        .w(width)
        .h(height)
        .radius(k.radius.md)
        .border(1.0, k.c.border_weak)
        .fill(background.unwrap_or(k.c.layer_01))
        .clip_rounded(k.radius.md);
    if slide.shapes.is_empty() {
        let mut body = col().w(width).padding(20.0).gap(8.0);
        if let Some(title) = &slide.title {
            body = body.child(
                text(title.clone())
                    .font(theme::SECTION_TITLE)
                    .color(ink)
                    .wrap(),
            );
        }
        body = body.child(text(slide.text.clone()).font(k.ty.ui).color(ink).wrap());
        return frame.child(body);
    }
    for (i, shape) in slide.shapes.iter().enumerate() {
        let at = |v: f64| v as f32 * scale;
        let (w, h) = (at(shape.w_pt).max(1.0), at(shape.h_pt).max(1.0));
        let mut body = col().w(w).h(h).clip_soft(0.0);
        if let Some(fill) = hex(shape.fill_hex.as_deref()) {
            body = body.fill(fill);
        }
        if let Some(stroke) = hex(shape.stroke_hex.as_deref()) {
            body = body.border(1.0, stroke);
        }
        if let Some(pixels) = pictures.get(&(index, i)) {
            body = body.child(el().pixels_fit(pixels, SurfaceFit::Fit).w(w).h(h));
        } else if !shape.rows.is_empty() {
            body = body.child(grid(k, &shape.rows, false));
        } else if let Some(value) = &shape.text {
            let size = (shape.font_size.unwrap_or(18.0) as f32 * 0.72).clamp(9.0, 28.0);
            let base = if shape.bold {
                k.ty.body_medium
            } else {
                k.ty.body
            };
            let mut line = text(value.clone())
                .font(rune::TextStyle {
                    size,
                    line_height: size * 1.3,
                    ..base
                })
                .color(hex(shape.color_hex.as_deref()).unwrap_or(ink))
                .wrap()
                .w_full();
            match shape.align.as_deref() {
                Some("center" | "ctr") => line = line.align(Align::Center),
                Some("right" | "r") => line = line.align(Align::End),
                _ => {}
            }
            body = body.child(line);
        }
        frame = frame.child(body.absolute(at(shape.x_pt), at(shape.y_pt)));
    }
    frame
}

/// The body of a loaded preview. `page` is the slide or sheet picked, `raw`
/// asks for the plain text instead of the rendered form.
pub fn body(k: &Kit, doc: &Doc, page: usize, raw: bool, zoom: f32, width: f32, height: f32) -> El {
    if raw {
        let value = if doc.text.is_empty() {
            "No extracted text available.".to_owned()
        } else {
            doc.text.clone()
        };
        return scrolled(k, "preview-text", height, mono(&value, k));
    }
    match &doc.visual {
        Visual::None => scrolled(k, "preview-text", height, mono(&doc.text, k)),
        Visual::Image(pixels) => scrolled(k, "preview-image", height, picture(pixels, width)),
        Visual::Docx(blocks, pictures) => {
            scrolled(k, "preview-doc", height, document(k, blocks, pictures))
        }
        Visual::Slides(slides, pictures) => {
            let page = page.min(slides.len().saturating_sub(1));
            match slides.get(page) {
                Some(current) => {
                    let fit = width.min(height * (current.width_pt / current.height_pt) as f32);
                    col()
                        .key("preview-slide")
                        .w_full()
                        .h(height)
                        .scroll_xy()
                        .scroll_bar(k)
                        .child(slide(k, current, page, pictures, fit * zoom))
                }
                None => widgets::muted(k, "This presentation has no slides."),
            }
        }
        Visual::Sheets(sheets) => {
            let page = page.min(sheets.len().saturating_sub(1));
            match sheets.get(page) {
                Some(sheet) => {
                    let mut content = col().w_full().gap(8.0);
                    if !sheet.range.is_empty() {
                        content = content.child(widgets::muted(k, &sheet.range));
                    }
                    content = content.child(grid(k, &sheet.rows, true));
                    if sheet.truncated {
                        content = content.child(widgets::muted(
                            k,
                            "Showing the first rows and columns. Open the file for the full workbook.",
                        ));
                    }
                    scrolled(k, "preview-sheet", height, content)
                }
                None => widgets::muted(k, "This workbook has no sheets."),
            }
        }
        Visual::Pages(pages) => {
            let mut content = col().w_full().gap(16.0);
            for (number, value) in pages {
                content = content.child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(widgets::muted(k, &format!("Page {number}")))
                        .child(mono(value, k)),
                );
            }
            scrolled(k, "preview-pages", height, content)
        }
        Visual::Markdown(source) => scrolled(
            k,
            "preview-markdown",
            height,
            col().w_full().child(Markdown::new(source.clone()).build(k)),
        ),
        Visual::Table(rows, more) => {
            let mut content = col().w_full().gap(8.0).child(grid(k, rows, false));
            if *more {
                content = content.child(widgets::muted(
                    k,
                    "Showing the first rows. Open the file for the rest.",
                ));
            }
            scrolled(k, "preview-table", height, content)
        }
    }
}
