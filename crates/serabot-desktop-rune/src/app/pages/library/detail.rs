//! The item dialog, the image viewer and the delete confirmation.

use rune::{Cx, El, Key, KeyEvent, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, ScrollBar as _, SegmentedControl, Spinner};
use serabot_desktop::bot_library::{self, LibraryItem};
use serabot_desktop::session::humanize_label;

use super::preview::{self, Doc, Visual};
use super::{State, data, jobs, jobs_of, visible};
use crate::app::{App, widgets};

pub enum Content<T> {
    Loading,
    Failed(String),
    Ready(T),
}

pub struct Detail {
    pub id: String,
    /// None for files with no preview: the facts are shown instead.
    pub content: Option<Content<Doc>>,
    pub raw: bool,
    pub page: usize,
    pub zoom: f32,
}

pub struct Viewer {
    pub id: String,
    /// 1.0 fits the window.
    pub zoom: f32,
    pub content: Content<rune::Pixels>,
}

pub struct Confirm {
    pub id: String,
    pub name: String,
    pub error: Option<String>,
}

const ZOOM_MIN: f32 = 0.25;
const ZOOM_MAX: f32 = 4.0;
const ZOOM_STEP: f32 = 0.25;

fn find<'a>(state: &'a State, id: &str) -> Option<&'a LibraryItem> {
    state.items.iter().find(|i| i.id == id)
}

pub fn is_image(item: &LibraryItem) -> bool {
    preview::is_image(item.mime.as_deref(), &item.extension())
}

pub fn open(app: &mut App, tx: &mut Tx, id: &str) {
    let Some(item) = find(&app.ui.library, id) else {
        return;
    };
    let ext = item.extension();
    let image = is_image(item);
    let previewable = preview::is_previewable(item.mime.as_deref(), &ext);
    app.ui.library.detail = Some(Detail {
        id: id.to_owned(),
        content: previewable.then_some(Content::Loading),
        raw: false,
        page: 0,
        zoom: 1.0,
    });
    if !previewable {
        return;
    }
    let hash = id.to_owned();
    let wanted = hash.clone();
    jobs::call(
        app,
        tx,
        jobs_of,
        move |client| preview::load(client, &hash, &ext, image),
        move |app, result, _| {
            if let Some(detail) = app.ui.library.detail.as_mut()
                && detail.id == wanted
            {
                detail.content = Some(match result {
                    Ok(doc) => Content::Ready(doc),
                    Err(error) => Content::Failed(error),
                });
            }
        },
    );
}

pub fn view_image(app: &mut App, tx: &mut Tx, id: &str) {
    app.ui.library.detail = None;
    app.ui.library.viewer = Some(Viewer {
        id: id.to_owned(),
        zoom: 1.0,
        content: Content::Loading,
    });
    let hash = id.to_owned();
    let wanted = hash.clone();
    jobs::call(
        app,
        tx,
        jobs_of,
        move |client| preview::full_image(client, &hash),
        move |app, result, _| {
            if let Some(viewer) = app.ui.library.viewer.as_mut()
                && viewer.id == wanted
            {
                viewer.content = match result {
                    Ok(pixels) => Content::Ready(pixels),
                    Err(error) => Content::Failed(error),
                };
            }
        },
    );
}

/// The images the viewer steps through, in the order on screen.
fn images(state: &State) -> Vec<&LibraryItem> {
    visible(state, &jobs::today())
        .into_iter()
        .filter(|i| is_image(i))
        .collect()
}

pub fn step(app: &mut App, tx: &mut Tx, by: isize) {
    let Some(viewer) = app.ui.library.viewer.as_ref() else {
        return;
    };
    let list = images(&app.ui.library);
    if list.len() < 2 {
        return;
    }
    let at = list.iter().position(|i| i.id == viewer.id).unwrap_or(0) as isize;
    let next = (at + by).rem_euclid(list.len() as isize) as usize;
    let id = list[next].id.clone();
    view_image(app, tx, &id);
}

pub fn zoom(app: &mut App, by: f32) {
    if let Some(viewer) = app.ui.library.viewer.as_mut() {
        viewer.zoom = if by == 0.0 {
            1.0
        } else {
            (viewer.zoom + by).clamp(ZOOM_MIN, ZOOM_MAX)
        };
    }
}

fn viewer_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    match &event.key {
        Key::Left => step(app, tx, -1),
        Key::Right => step(app, tx, 1),
        Key::Text(t) if t == "+" || t == "=" => zoom(app, ZOOM_STEP),
        Key::Text(t) if t == "-" => zoom(app, -ZOOM_STEP),
        Key::Text(t) if t == "0" => zoom(app, 0.0),
        _ => return false,
    }
    true
}

fn go_to_chat(app: &mut App, conversation: String) {
    app.ui.library.detail = None;
    app.ui.library.viewer = None;
    app.session.open_conversation(conversation);
}

fn ask_delete(app: &mut App, id: &str) {
    let Some(item) = find(&app.ui.library, id) else {
        return;
    };
    app.ui.library.confirm = Some(Confirm {
        id: id.to_owned(),
        name: item.label(),
        error: None,
    });
}

fn button(k: &Kit, key: &str, label: &str, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .on_press(on)
        .build(k)
        .key(key.to_owned())
}

fn loading(k: &Kit, label: &str, height: f32) -> El {
    col()
        .w_full()
        .h(height)
        .items_center()
        .justify_center()
        .gap(8.0)
        .child(Spinner::new().build(k))
        .child(widgets::muted(k, label))
}

fn mirror(state: &State) -> String {
    match &state.onedrive {
        Some(o) if o.mirror && o.connected => format!("OneDrive ({})", o.folder),
        Some(o) if o.mirror => "OneDrive not connected".to_owned(),
        Some(_) => "OneDrive off".to_owned(),
        None => "Checking OneDrive".to_owned(),
    }
}

/// `2030-01-05T10:20:00Z` as `2030-01-05 10:20`.
pub fn stamp(raw: &str) -> String {
    raw.chars()
        .take(16)
        .map(|c| if c == 'T' { ' ' } else { c })
        .collect()
}

fn source(item: &LibraryItem) -> String {
    if item.generated() {
        format!("Made by bots ({})", humanize_label(&item.tool))
    } else {
        "Uploaded by you".to_owned()
    }
}

/// The names of the two ways to look at a file, when there are two.
fn modes(doc: &Doc) -> Option<[&'static str; 2]> {
    if doc.text.is_empty() {
        return None;
    }
    match doc.visual {
        Visual::Docx(..) => Some(["Document", "Text"]),
        Visual::Slides(..) => Some(["Slides", "Text"]),
        Visual::Pages(..) => Some(["Pages", "Text"]),
        Visual::Markdown(..) => Some(["Rendered", "Raw"]),
        Visual::Table(..) => Some(["Table", "Raw"]),
        _ => None,
    }
}

fn detail_body(
    k: &Kit,
    state: &State,
    detail: &Detail,
    item: &LibraryItem,
    size: (f32, f32),
) -> El {
    let (width, height) = size;
    let mut meta = vec![
        stamp(&item.created_at),
        bot_library::human_size(item.size_bytes).unwrap_or_default(),
        source(item),
    ];
    if let Some(title) = item.conversation_title.as_deref().filter(|t| !t.is_empty()) {
        meta.push(format!("Chat: {title}"));
    }
    meta.push(mirror(state));
    meta.retain(|m| !m.is_empty());
    let mut body = col()
        .w_full()
        .gap(12.0)
        .px(16.0)
        .py(8.0)
        .child(widgets::muted(k, &meta.join(" · ")));
    match &detail.content {
        None => {
            body = body.child(widgets::muted(
                k,
                "No in-app preview for this file type. Open it with its app instead.",
            ));
        }
        Some(Content::Loading) => body = body.child(loading(k, "Loading preview", height)),
        Some(Content::Failed(error)) => body = body.child(widgets::muted(k, error)),
        Some(Content::Ready(doc)) => {
            let pages = match &doc.visual {
                Visual::Slides(slides, _) => slides.len(),
                Visual::Sheets(sheets) => sheets.len(),
                _ => 0,
            };
            let mut bar = row().w_full().items_center().gap(12.0).flex_wrap();
            let mut used = false;
            if let Some(names) = modes(doc) {
                used = true;
                bar = bar.child(
                    SegmentedControl::new(&names, Some(usize::from(detail.raw)))
                        .key("detail-mode")
                        .label("Preview mode")
                        .fit()
                        .on_pick(|s: &mut App, i, _| {
                            if let Some(d) = s.ui.library.detail.as_mut() {
                                d.raw = i == 1;
                            }
                        })
                        .build(k),
                );
            }
            if let Visual::Sheets(sheets) = &doc.visual
                && sheets.len() > 1
            {
                used = true;
                let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
                bar = bar.child(
                    col().max_w(width).scroll_x().child(
                        SegmentedControl::new(&names, Some(detail.page.min(pages - 1)))
                            .key("detail-sheet")
                            .label("Sheet")
                            .fit()
                            .on_pick(|s: &mut App, i, _| {
                                if let Some(d) = s.ui.library.detail.as_mut() {
                                    d.page = i;
                                }
                            })
                            .build(k),
                    ),
                );
            }
            if matches!(doc.visual, Visual::Slides(..)) && !detail.raw && pages > 0 {
                used = true;
                let at = detail.page.min(pages - 1);
                let turn = move |s: &mut App, to: usize| {
                    if let Some(d) = s.ui.library.detail.as_mut() {
                        d.page = to;
                    }
                };
                let size = |s: &mut App, by: f32| {
                    if let Some(d) = s.ui.library.detail.as_mut() {
                        d.zoom = (d.zoom + by).clamp(0.4, 2.0);
                    }
                };
                bar = bar
                    .child(
                        Button::new("Previous slide")
                            .variant(ButtonVariant::Ghost)
                            .disabled(at == 0)
                            .on_press(move |s: &mut App| turn(s, at.saturating_sub(1)))
                            .build(k)
                            .key("slide-previous"),
                    )
                    .child(widgets::muted(k, &format!("Slide {} of {pages}", at + 1)))
                    .child(
                        Button::new("Next slide")
                            .variant(ButtonVariant::Ghost)
                            .disabled(at + 1 >= pages)
                            .on_press(move |s: &mut App| turn(s, at + 1))
                            .build(k)
                            .key("slide-next"),
                    )
                    .child(button(k, "slide-smaller", "Smaller", move |s, _| {
                        size(s, -0.15)
                    }))
                    .child(button(k, "slide-larger", "Larger", move |s, _| {
                        size(s, 0.15)
                    }));
            }
            if used {
                body = body.child(bar);
            }
            body = body.child(preview::body(
                k,
                doc,
                detail.page,
                detail.raw,
                detail.zoom,
                width,
                height,
            ));
            if doc.truncated {
                body = body.child(widgets::muted(
                    k,
                    "Preview shortened. Open the file for the full content.",
                ));
            }
        }
    }
    let id = item.id.clone();
    let mut actions = row().w_full().flex_wrap().gap(8.0);
    let hash = id.clone();
    actions = actions.child(
        Button::new("Open with default app")
            .variant(ButtonVariant::Neutral)
            .leading(rune::icon(&crate::app::icons::EXTERNAL, 16.0))
            .on_press(move |s: &mut App| s.session.open_artifact(hash.clone()))
            .build(k)
            .key("detail-open"),
    );
    let hash = id.clone();
    actions = actions.child(button(k, "detail-reveal", "Show in folder", move |s, _| {
        s.session.reveal_artifact(hash.clone())
    }));
    let hash = id.clone();
    actions = actions.child(button(
        k,
        "detail-save",
        "Save to Downloads",
        move |s, _| s.session.download_artifact(hash.clone()),
    ));
    if is_image(item) {
        let hash = id.clone();
        actions = actions.child(button(k, "detail-full", "View full size", move |s, tx| {
            view_image(s, tx, &hash)
        }));
    }
    if item.generated() && !item.conversation_id.is_empty() {
        let conversation = item.conversation_id.clone();
        actions = actions.child(button(k, "detail-chat", "Go to chat", move |s, _| {
            go_to_chat(s, conversation.clone())
        }));
    }
    let hash = id.clone();
    actions = actions.child(button(
        k,
        "detail-index",
        "Add to document search",
        move |s, tx| data::index(s, tx, hash.clone()),
    ));
    body.child(actions)
}

fn detail_dialog(s: &App, k: &Kit, window: (f32, f32), layer: &mut Vec<El>) {
    let state = &s.ui.library;
    let Some(detail) = &state.detail else {
        return;
    };
    let Some(item) = find(state, &detail.id) else {
        return;
    };
    let width = (window.0 - 80.0).min(860.0);
    let preview_height = (window.1 - 370.0).clamp(160.0, 520.0);
    let id = item.id.clone();
    let attach = id.clone();
    let footer = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut App| ask_delete(s, &id))
                .build(k)
                .key("detail-delete"),
        )
        .child(col().grow(1.0).min_w(0.0))
        .child(
            Button::new(if state.attaching {
                "Attaching"
            } else {
                "Attach to chat"
            })
            .variant(ButtonVariant::Submit)
            .disabled(state.attaching)
            .on_press(move |s: &mut App, tx: &mut Tx| data::attach(s, tx, &attach))
            .build(k)
            .key("detail-attach"),
        );
    let body = detail_body(k, state, detail, item, (width - 32.0, preview_height));
    Dialog::new("library-item", item.label())
        .width(width)
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.ui.library.detail = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

fn viewer_dialog(s: &App, k: &Kit, window: (f32, f32), layer: &mut Vec<El>) {
    let state = &s.ui.library;
    let Some(viewer) = &state.viewer else {
        return;
    };
    let Some(item) = find(state, &viewer.id) else {
        return;
    };
    let width = window.0 - 80.0;
    let height = window.1 - 250.0;
    let list = images(state);
    let at = list.iter().position(|i| i.id == item.id).unwrap_or(0);
    let meta = format!(
        "Image {} of {} · {} · {}",
        at + 1,
        list.len().max(1),
        bot_library::human_size(item.size_bytes).unwrap_or_default(),
        item.day()
    );
    let picture = match &viewer.content {
        Content::Loading => loading(k, "Loading image", height),
        Content::Failed(error) => col()
            .w_full()
            .h(height)
            .items_center()
            .justify_center()
            .child(widgets::muted(k, error)),
        Content::Ready(pixels) => {
            let (pw, ph) = pixels.size();
            let (w, h) = (pw as f32, ph as f32);
            let fit = ((width - 32.0) / w.max(1.0))
                .min(height / h.max(1.0))
                .min(1.0);
            let scale = fit * viewer.zoom;
            col()
                .key("viewer-canvas")
                .w_full()
                .h(height)
                .scroll_xy()
                .child(
                    el().pixels_fit(pixels, SurfaceFit::Fit)
                        .w(w * scale)
                        .h(h * scale)
                        .label(item.label()),
                )
                .scroll_bar(k)
        }
    };
    let single = list.len() < 2;
    let mut bar = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            Button::new("Previous")
                .variant(ButtonVariant::Ghost)
                .disabled(single)
                .on_press(|s: &mut App, tx: &mut Tx| step(s, tx, -1))
                .build(k)
                .key("viewer-previous"),
        )
        .child(
            Button::new("Next")
                .variant(ButtonVariant::Ghost)
                .disabled(single)
                .on_press(|s: &mut App, tx: &mut Tx| step(s, tx, 1))
                .build(k)
                .key("viewer-next"),
        )
        .child(button(k, "viewer-out", "Zoom out", |s, _| {
            zoom(s, -ZOOM_STEP)
        }))
        .child(button(k, "viewer-reset", "Fit", |s, _| zoom(s, 0.0)))
        .child(button(k, "viewer-in", "Zoom in", |s, _| zoom(s, ZOOM_STEP)))
        .child(widgets::muted(
            k,
            &format!("{}%", (viewer.zoom * 100.0).round() as i32),
        ));
    let id = item.id.clone();
    let hash = id.clone();
    bar = bar.child(button(
        k,
        "viewer-save",
        "Save to Downloads",
        move |s, _| s.session.download_artifact(hash.clone()),
    ));
    let hash = id.clone();
    bar = bar.child(button(
        k,
        "viewer-open",
        "Open with default app",
        move |s, _| s.session.open_artifact(hash.clone()),
    ));
    if item.generated() && !item.conversation_id.is_empty() {
        let conversation = item.conversation_id.clone();
        bar = bar.child(button(k, "viewer-chat", "Go to chat", move |s, _| {
            go_to_chat(s, conversation.clone())
        }));
    }
    let body = col()
        .w_full()
        .gap(8.0)
        .px(16.0)
        .py(8.0)
        .child(text(meta).font(k.ty.small).color(k.c.text_muted).wrap())
        .child(picture)
        .child(bar);
    Dialog::new("library-viewer", item.label())
        .width(width)
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.ui.library.viewer = None)
        .on_key(viewer_key)
        .child(body)
        .build(k, layer);
}

fn confirm_dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let state = &s.ui.library;
    let Some(confirm) = &state.confirm else {
        return;
    };
    let mut body = col()
        .w_full()
        .gap(8.0)
        .px(16.0)
        .py(8.0)
        .child(widgets::muted(
            k,
            &format!(
                "\"{}\" will be removed from your Library. This cannot be undone.",
                confirm.name
            ),
        ));
    if let Some(error) = &confirm.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .child(button(k, "delete-cancel", "Cancel", |s, _| {
            s.ui.library.confirm = None
        }))
        .child(
            Button::new(if state.deleting {
                "Deleting"
            } else {
                "Delete file"
            })
            .variant(ButtonVariant::Danger)
            .disabled(state.deleting)
            .on_press(|s: &mut App, tx: &mut Tx| data::delete(s, tx))
            .build(k)
            .key("delete-yes"),
        );
    Dialog::alert("library-delete", "Delete this file?")
        .open(true)
        .width(440.0)
        .child(body)
        .footer(footer)
        .on_close(|s: &mut App| s.ui.library.confirm = None)
        .build(k, layer);
}

pub fn overlays(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) {
    let window = cx.window_size();
    detail_dialog(s, k, window, layer);
    viewer_dialog(s, k, window, layer);
    confirm_dialog(s, k, layer);
}
