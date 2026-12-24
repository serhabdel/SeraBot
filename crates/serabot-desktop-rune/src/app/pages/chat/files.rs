//! Files in the chat: what a message carries, what a reply made, what the composer holds.

use rune::{El, col, row};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Kit, Spinner};
use serabot_desktop::media_view::{inline_player, pending_jobs, placeholder_label};
use serabot_desktop::preview::preview_kind_for_entry;
use serabot_desktop::{AttachmentInfo, LibraryEntry};

use super::helpers::{self, button, line};
use super::{room, toggle_open};
use crate::app::{App, icons, widgets};

/// Files listed under the transcript before "Show all".
const MAX_CARDS: usize = 4;

fn chip(k: &Kit, image: bool, name: &str, size: Option<u64>) -> El {
    let mut chip = row()
        .max_w(280.0)
        .items_center()
        .gap(6.0)
        .pl(8.0)
        .pr(4.0)
        .min_h(32.0)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .help(name.to_owned())
        .child(widgets::icon(
            k,
            if image {
                &icons::IMAGE
            } else {
                &icons::PAPERCLIP
            },
            14.0,
        ))
        .child(line(name.to_owned(), k.ty.small_medium, k.c.text_base));
    if let Some(size) = size {
        chip = chip.child(helpers::para(
            helpers::size_label(size),
            k.ty.small,
            k.c.text_muted,
        ));
    }
    chip
}

/// Files a person attached. Pressing the button saves a copy.
pub fn attached(s: &App, k: &Kit, files: &[AttachmentInfo]) -> El {
    let mut out = row()
        .flex_wrap()
        .gap(6.0)
        .max_w_full()
        .role("list")
        .label("Attached files");
    for file in files {
        let id = file.id.clone();
        out = out.child(
            chip(k, file.is_image, &file.filename, Some(file.size_bytes))
                .key(format!("file-{}", file.id))
                .role("listitem")
                .child(
                    IconButton::new(&icons::DOWNLOAD)
                        .label(format!("Download {}", file.filename))
                        .variant(IconButtonVariant::Ghost)
                        .side(24.0)
                        .disabled(s.session.downloading)
                        .on_press(move |s: &mut App| s.session.download_attachment(id.clone()))
                        .build(k),
                ),
        );
    }
    out
}

/// Files a reply made: preview, open in the default app, save a copy.
pub fn made(s: &App, k: &Kit, entries: &[LibraryEntry]) -> El {
    let mut out = col()
        .w_full()
        .gap(4.0)
        .role("list")
        .label("Files from this reply");
    for entry in entries {
        out = out.child(made_row(s, k, entry));
    }
    out
}

fn made_row(s: &App, k: &Kit, entry: &LibraryEntry) -> El {
    let name = entry
        .title
        .clone()
        .or_else(|| entry.filename.clone())
        .unwrap_or_else(|| "Untitled file".to_owned());
    let mime = entry.mime.as_deref().unwrap_or_default();
    let busy = s.session.downloading;
    let (open_hash, save_hash) = (entry.hash.clone(), entry.hash.clone());
    let glyph = if mime.starts_with("image/") {
        &icons::IMAGE
    } else {
        &icons::PAPERCLIP
    };
    let mut out = row()
        .key(format!("made-{}", entry.hash))
        .role("listitem")
        .w_full()
        .min_h(44.0)
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(4.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(widgets::icon(k, glyph, 16.0))
        .child(
            line(name, k.ty.ui, k.c.text_base).grow(1.0).help(
                entry
                    .filename
                    .clone()
                    .unwrap_or_else(|| "No file name".into()),
            ),
        );
    if preview_kind_for_entry(entry.filename.as_deref(), entry.mime.as_deref()).is_some() {
        let hash = entry.hash.clone();
        out = out.child(button(k, "Preview", ButtonVariant::Ghost, move |s| {
            s.session.open_preview_dock(&hash);
        }));
    }
    out.child(
        Button::new(if inline_player(mime).is_some() {
            "Play"
        } else {
            "Open"
        })
        .variant(ButtonVariant::Ghost)
        .help("Opens in the default app")
        .disabled(busy)
        .on_press(move |s: &mut App| s.session.open_artifact(open_hash.clone()))
        .build(k),
    )
    .child(
        IconButton::new(&icons::DOWNLOAD)
            .label("Save as…")
            .help("Save as…")
            .variant(IconButtonVariant::Ghost)
            .side(28.0)
            .disabled(busy)
            .on_press(move |s: &mut App| s.session.save_artifact_as(save_hash.clone()))
            .build(k),
    )
}

/// Media still being made, and files that belong to no message on screen.
pub fn trailing(s: &App, k: &Kit, entries: &[LibraryEntry]) -> El {
    let mut out = col().w_full().gap(4.0);
    for job in pending_jobs(&s.session.state.media_jobs) {
        out = out.child(
            row()
                .key(format!("media-job-{}", job.id))
                .role("status")
                .w_full()
                .min_h(36.0)
                .items_center()
                .gap(8.0)
                .child(Spinner::new().size(14.0).build(k))
                .child(line(
                    helpers::plain(&placeholder_label(job)),
                    k.ty.ui,
                    k.c.text_base,
                ))
                .child(line(
                    s.session.bot_display_name(&job.bot),
                    k.ty.small,
                    k.c.text_muted,
                )),
        );
    }
    let all = room(s).open.contains("all-files");
    let shown = if all {
        entries.len()
    } else {
        entries.len().min(MAX_CARDS)
    };
    out = out.child(made(s, k, &entries[..shown]));
    if entries.len() > MAX_CARDS {
        let label = if all {
            "Show fewer".to_owned()
        } else {
            format!("Show all {} files", entries.len())
        };
        out = out.child(button(k, &label, ButtonVariant::Ghost, |s| {
            toggle_open(s, "all-files");
        }));
    }
    out
}

/// Files waiting in the composer, uploads in progress and why one was refused.
pub fn held(s: &App, k: &Kit) -> Option<El> {
    let session = &s.session;
    let uploading = session.uploading || session.upload_pending() > 0;
    if session.composer_files.is_empty() && !uploading && session.attach_notice.is_none() {
        return None;
    }
    let mut out = col().w_full().gap(6.0);
    if let Some(notice) = &session.attach_notice {
        out = out.child(
            row()
                .w_full()
                .role("alert")
                .items_center()
                .gap(8.0)
                .child(helpers::para(helpers::plain(notice), k.ty.ui, k.c.danger.fg).grow(1.0))
                .child(helpers::ghost_icon(
                    k,
                    &icons::X,
                    "Dismiss the file notice",
                    |s| {
                        s.session.attach_notice = None;
                    },
                )),
        );
    }
    let mut chips = row().w_full().flex_wrap().gap(6.0);
    for file in &session.composer_files {
        let id = file.id.clone();
        chips = chips.child(
            chip(k, file.is_image, &file.filename, Some(file.size_bytes))
                .key(format!("held-{}", file.id))
                .child(
                    IconButton::new(&icons::X)
                        .label(format!("Remove {}", file.filename))
                        .variant(IconButtonVariant::Ghost)
                        .side(24.0)
                        .on_press(move |s: &mut App| s.session.remove_attachment(&id))
                        .build(k),
                ),
        );
    }
    if uploading {
        chips = chips.child(
            row()
                .role("status")
                .items_center()
                .gap(6.0)
                .min_h(32.0)
                .child(Spinner::new().size(14.0).build(k))
                .child(line("Uploading…", k.ty.small, k.c.text_muted)),
        );
    }
    Some(out.child(chips))
}
