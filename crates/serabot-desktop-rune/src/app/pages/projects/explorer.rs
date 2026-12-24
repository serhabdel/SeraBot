//! Project cards, breadcrumbs and the file tree.

use rune::{El, TextStyle, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, FileNode, Kit, TextInput, Tree, TreeItem};
use serabot_desktop::projects::{
    CheckStatus, FileRow, format_bytes, format_relative_stamp, project_breadcrumbs,
};
use serabot_desktop::workflows::now_secs;

use super::{Next, State, load, problems};
use crate::app::{App, widgets};

const CARD: f32 = 250.0;
const FILES: f32 = 232.0;

pub fn cards(k: &Kit, state: &State) -> El {
    let now = now_secs();
    let mut list = row().w_full().flex_wrap().gap(8.0);
    for project in &state.projects {
        let slug = project.slug.clone();
        let on = state.selected.as_deref() == Some(slug.as_str());
        let status = state
            .summaries
            .get(&slug)
            .map_or(CheckStatus::Unchecked, |s| s.status);
        let when = state
            .modified
            .get(&slug)
            .and_then(Option::as_deref)
            .map_or_else(
                || "Open to inspect".to_owned(),
                |raw| format_relative_stamp(raw, now),
            );
        let meta = format!(
            "{} {} · {} · {when}",
            project.file_count,
            if project.file_count == 1 {
                "file"
            } else {
                "files"
            },
            format_bytes(project.total_bytes),
        );
        let small = |value: String| {
            text(value)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .w_full()
        };
        let pick = slug.clone();
        list = list.child(
            col()
                .key(format!("project-{slug}"))
                .role("button")
                .label(format!("{slug}, {}, {meta}", status.label()))
                .a11y_selected(on)
                .focusable(true)
                .w(CARD)
                .gap(2.0)
                .padding(10.0)
                .radius(k.radius.md)
                .border(
                    if on { 2.0 } else { 1.0 },
                    if on { k.c.text_accent } else { k.c.border_weak },
                )
                .hover_fill(k.c.hover)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    if s.ui.projects.selected.as_deref() != Some(pick.as_str()) {
                        load::go(s, tx, Next::Project(pick.clone()));
                    }
                })
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(slug.clone())
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(problems::status_word(k, status)),
                )
                .child(small(format!("projects/{slug}")))
                .child(small(meta.clone())),
        );
    }
    list
}

pub fn breadcrumbs(k: &Kit, state: &State) -> El {
    let slug = state.selected.as_deref();
    let open = state.open.as_ref().map(|o| o.path.as_str());
    let crumbs = project_breadcrumbs(slug, open);
    let mut line = row().w_full().flex_wrap().items_center().gap(4.0);
    for (i, crumb) in crumbs.iter().enumerate() {
        if i > 0 {
            line = line.child(text("/").font(k.ty.small).color(k.c.text_faint));
        }
        if Some(crumb.as_str()) == slug && open.is_some() {
            line = line.child(
                Button::new(crumb.clone())
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App, tx: &mut Tx| load::go(s, tx, Next::Close))
                    .build(k)
                    .key("crumb-project"),
            );
        } else {
            line = line.child(text(crumb.clone()).font(k.ty.small).color(k.c.text_muted));
        }
    }
    let project = state
        .projects
        .iter()
        .find(|p| Some(p.slug.as_str()) == slug);
    let mut facts = vec![format_bytes(project.map_or(0, |p| p.total_bytes))];
    let summary = slug.and_then(|s| state.summaries.get(s));
    if let Some(raw) = slug
        .and_then(|s| state.modified.get(s).and_then(Option::as_deref))
        .or_else(|| summary.and_then(|s| s.finished_at.as_deref()))
    {
        facts.push(format!(
            "Updated {}",
            format_relative_stamp(raw, now_secs())
        ));
    }
    line.child(col().grow(1.0).min_w(0.0)).child(
        text(facts.join(" · "))
            .font(k.ty.small)
            .color(k.c.text_muted),
    )
}

pub fn files(s: &App, k: &Kit, height: f32) -> El {
    let state = &s.ui.projects;
    let mut pane = col()
        .w(FILES)
        .h(height)
        .gap(8.0)
        .child(
            TextInput::new(&state.subfolder)
                .placeholder("Subfolder (optional)")
                .label("Upload into subfolder")
                .width(None)
                .on_edit(|s: &mut App| &mut s.ui.projects.subfolder)
                .build(k)
                .key("project-subfolder"),
        )
        .child(
            Button::new(if state.busy { "Working" } else { "Upload file" })
                .variant(ButtonVariant::Neutral)
                .disabled(state.busy)
                .on_press(|_: &mut App, tx: &mut Tx| load::pick_upload(tx))
                .build(k)
                .key("project-upload"),
        );
    if state.files.is_empty() {
        let note = if state.files_loading {
            "Loading files"
        } else {
            "Folder is empty. Upload a file or ask a bot to file an attachment here."
        };
        return pane.child(widgets::muted(k, note));
    }
    let muted = k.c.text_muted;
    let size_font: TextStyle = k.ty.small;
    pane = pane.child(
        col().w_full().grow(1.0).min_h(0.0).child(
            Tree::new(
                |s: &App| &s.ui.projects.tree,
                |s: &mut App| &mut s.ui.projects.tree,
                |n: &FileNode<FileRow>| n.label(),
            )
            .name("Project files")
            .row(move |node, row| {
                let item = TreeItem::file(node, row);
                match &node.data {
                    Some(file) => item.trailing(
                        text(format_bytes(file.size_bytes))
                            .font(size_font)
                            .color(muted),
                    ),
                    None => item,
                }
            })
            .open_on_click(true)
            .on_open(|s: &mut App, id, tx| {
                load::go(s, tx, Next::File(id.to_owned(), None));
            })
            .build(s, k),
        ),
    );
    pane
}
