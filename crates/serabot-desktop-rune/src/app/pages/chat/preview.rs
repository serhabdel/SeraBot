//! A file opened from the chat: its text, slides, sheets or picture, read-only.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use rune::{Cx, El, ImageCache, Pixels, SurfaceFit, col, row};
use rune_kit::{BadgeVariant, ButtonVariant, Callout, Dialog, Kit, ScrollBar as _, Skeleton};
use serabot_desktop::preview::{ArtifactPreview, DocBlockVisual, PreviewVisual};

use super::helpers::{self, badge, button, line, para};
use super::live::code_box;
use crate::app::App;

const MAX_ROWS: usize = 100;
const MAX_COLS: usize = 12;
/// Where a picture is scaled to before it is drawn.
const PICTURE: [f32; 2] = [1_200.0, 1_200.0];

pub fn overlay(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) {
    let state = &s.session.state;
    let Some(hash) = &state.preview_dock_hash else {
        return;
    };
    let window = cx.window_size();
    let found = state.doc_previews.get(hash);
    let entry = state.library.iter().find(|entry| entry.hash == *hash);
    let title = found
        .and_then(Option::as_ref)
        .and_then(|preview| preview.title.clone().or_else(|| preview.filename.clone()))
        .or_else(|| entry.and_then(|entry| entry.title.clone().or_else(|| entry.filename.clone())))
        .unwrap_or_else(|| "File preview".to_owned());
    let body = match found {
        Some(Some(preview)) => content(k, cx, hash, preview),
        None if s.session.doc_previews_pending.contains(hash) => col()
            .w_full()
            .label("Loading the preview")
            .child(Skeleton::new().lines(6).build(k)),
        _ => Callout::neutral()
            .title("No preview for this file")
            .description("Open it in its own app, or save a copy.")
            .build(k),
    };
    let (open, save) = (hash.clone(), hash.clone());
    Dialog::new("preview", title)
        .open(true)
        .width(dialog_width(cx))
        .child(
            col()
                .key("preview-body")
                .w_full()
                .max_h((window.1 - 260.0).max(240.0))
                .scroll(rune::ScrollSpec::default())
                .child(body)
                .scroll_bar(k),
        )
        .footer(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(button(k, "Save as…", ButtonVariant::Ghost, move |s| {
                    s.session.save_artifact_as(save.clone());
                }))
                .child(button(k, "Open", ButtonVariant::Neutral, move |s| {
                    s.session.open_artifact(open.clone());
                })),
        )
        .on_close(|s: &mut App| s.session.close_preview_dock())
        .build(k, layer);
}

fn dialog_width(cx: &Cx<App>) -> f32 {
    (cx.window_size().0 - 120.0).clamp(480.0, 860.0)
}

fn content(k: &Kit, cx: &mut Cx<App>, hash: &str, preview: &ArtifactPreview) -> El {
    let mut body = col().w_full().gap(16.0);
    if preview.truncated {
        body = body.child(badge(
            k,
            "Only the first part is shown",
            BadgeVariant::Neutral,
        ));
    }
    let plain = || preview.text.clone().unwrap_or_default();
    match &preview.visual {
        PreviewVisual::Image { data_url, .. } => body.child(picture(k, cx, hash, data_url)),
        PreviewVisual::Pdf { page_count, pages } => {
            for page in pages {
                body = body.child(sheet(
                    k,
                    &format!("Page {} of {page_count}", page.page),
                    para(page.text.clone(), k.ty.body, k.c.text_base).selectable(true),
                ));
            }
            body
        }
        PreviewVisual::Pptx {
            slide_count,
            slides,
        } => {
            for slide in slides {
                let mut copy = col().w_full().gap(6.0);
                if let Some(title) = &slide.title {
                    copy = copy.child(para(title.clone(), k.ty.body_medium, k.c.text_base));
                }
                copy =
                    copy.child(para(slide.text.clone(), k.ty.body, k.c.text_base).selectable(true));
                body = body.child(sheet(
                    k,
                    &format!("Slide {} of {slide_count}", slide.slide),
                    copy,
                ));
            }
            body
        }
        PreviewVisual::Xlsx { sheets } => {
            for one in sheets {
                body = body.child(sheet(k, &one.name, grid(k, &one.rows)));
            }
            body
        }
        PreviewVisual::Docx { blocks } => {
            for block in blocks {
                body = body.child(doc_block(k, block));
            }
            body
        }
        PreviewVisual::Markdown { markdown } => body.child(
            rune_kit::Markdown::new(markdown.clone())
                .selectable(true)
                .wrap_anywhere(true)
                .html_as_text(true)
                .missing_image(rune_kit::markdown::MissingImage::AltText)
                .link_menu(false)
                .on_link(|s: &mut App, target: &str| {
                    if let Some(url) = serabot_desktop::chat_links::safe_chat_link(target) {
                        s.session.open_in_browser(url);
                    }
                })
                .build(k),
        ),
        PreviewVisual::PlainText => {
            body.child(code_box(k, "preview-text", &plain()).max_h(f32::MAX))
        }
    }
}

/// One page, slide or sheet under its name.
fn sheet(k: &Kit, name: &str, inner: El) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(line(name.to_owned(), k.ty.small_medium, k.c.text_muted))
        .child(inner)
}

fn doc_block(k: &Kit, block: &DocBlockVisual) -> El {
    match block {
        DocBlockVisual::Heading { level, text } => para(
            text.clone(),
            if *level <= 1 {
                crate::app::theme::SECTION_TITLE
            } else {
                k.ty.body_medium
            },
            k.c.text_base,
        ),
        DocBlockVisual::Paragraph { text } => {
            para(text.clone(), k.ty.body, k.c.text_base).selectable(true)
        }
        DocBlockVisual::ListItem { text, .. } => row()
            .w_full()
            .gap(8.0)
            .pl(8.0)
            .child(para("•", k.ty.body, k.c.text_muted))
            .child(para(text.clone(), k.ty.body, k.c.text_base).grow(1.0)),
        DocBlockVisual::Table { rows } => grid(k, rows),
        DocBlockVisual::Image { alt, .. } => para(
            alt.clone()
                .unwrap_or_else(|| "Picture in the document".to_owned()),
            k.ty.small,
            k.c.text_muted,
        ),
    }
}

/// Rows of plain cells; the first row is the heading. Wide tables scroll sideways.
pub fn grid(k: &Kit, rows: &[Vec<String>]) -> El {
    let mut table = col().role("table");
    for (index, cells) in rows.iter().take(MAX_ROWS).enumerate() {
        let mut out = row()
            .role("row")
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak);
        for cell in cells.iter().take(MAX_COLS) {
            out = out.child(
                line(
                    helpers::preview(cell, 80),
                    if index == 0 {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    },
                    if index == 0 {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    },
                )
                .w(128.0)
                .px(8.0)
                .py(6.0),
            );
        }
        table = table.child(out);
    }
    let mut body = col().w_full().gap(4.0).child(
        row()
            .key("grid")
            .w_full()
            .scroll_x()
            .child(table)
            .scroll_bar(k),
    );
    let hidden = rows.len().saturating_sub(MAX_ROWS);
    if hidden > 0 {
        body = body.child(para(
            format!("{hidden} more rows. Open the file to see them."),
            k.ty.small,
            k.c.text_muted,
        ));
    }
    body
}

// Pictures

type Decoded = Arc<Mutex<Option<Option<Pixels>>>>;

thread_local! {
    /// The last picture shown. Decoding is a pure function of its bytes, so this is a
    /// memo and not state.
    static PICTURE_MEMO: RefCell<Option<(String, Decoded)>> = const { RefCell::new(None) };
}

fn decode(data_url: &str) -> Option<Pixels> {
    let (head, body) = data_url.split_once(',')?;
    if !head.starts_with("data:image/") || !head.ends_with(";base64") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .ok()?;
    let image = ImageCache::new(Arc::new(|| {})).load_resized(bytes, PICTURE, 1.0, SurfaceFit::Fit);
    image.wait().ok()?;
    Some(image.pixels().clone())
}

/// Decodes off the interface thread and shows the picture once it is ready.
fn picture(k: &Kit, cx: &mut Cx<App>, hash: &str, data_url: &str) -> El {
    let width = dialog_width(cx) - 60.0;
    let slot = PICTURE_MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        if let Some((known, slot)) = memo.as_ref()
            && known == hash
        {
            return Arc::clone(slot);
        }
        let slot: Decoded = Arc::default();
        *memo = Some((hash.to_owned(), Arc::clone(&slot)));
        let (reply, source) = (Arc::clone(&slot), data_url.to_owned());
        let spawned = std::thread::Builder::new()
            .name("serabot-picture".into())
            .spawn(move || {
                let pixels = decode(&source);
                *reply.lock().unwrap_or_else(PoisonError::into_inner) = Some(pixels);
            });
        if spawned.is_err() {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(None);
        }
        slot
    });
    let ready = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
    match ready {
        Some(Some(pixels)) => {
            let (pw, ph) = pixels.size();
            let (w, h) = (pw as f32, ph as f32);
            let scale = (width / w.max(1.0)).min(1.0);
            rune::el()
                .pixels_fit(&pixels, SurfaceFit::Fit)
                .w(w * scale)
                .h(h * scale)
                .self_center()
                .label("Picture preview")
        }
        Some(None) => para(
            "This picture cannot be drawn here. Open it in its own app.",
            k.ty.ui,
            k.c.text_muted,
        ),
        None => {
            cx.wake_at_unix(helpers::now_ms() + 100);
            Skeleton::new().height(240.0).build(k).w_full()
        }
    }
}
