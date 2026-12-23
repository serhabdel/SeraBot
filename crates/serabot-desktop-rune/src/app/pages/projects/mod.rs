//! Projects: private server folders with a file tree, a text editor, check
//! diagnostics and the opt-in local rust-analyzer.

mod editor;
mod explorer;
mod load;
mod lsp;
mod problems;
mod scenes;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use rune::{Cx, El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, Skeleton, TextInput, TreeModel};
use serabot_desktop::projects::{DiagRow, DiagSummary, FileRow, ProjectRow};
use serabot_desktop::worker::Credentials;
use serde_json::Value;

pub use scenes::SCENES;

use super::library::jobs::{self, Jobs};
use crate::app::{App, icons, widgets};
use editor::OpenFile;

pub type FileTreeModel = TreeModel<rune_kit::FileNode<FileRow>>;

/// What the member was about to do when unsaved edits stood in the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    File(String, Option<u64>),
    Project(String),
    Close,
}

pub enum Confirm {
    DeleteFile(String),
    Discard(Next),
}

#[derive(Default)]
pub struct State {
    pub jobs: Jobs,
    owner: Option<Arc<Credentials>>,
    loaded: bool,
    loading: bool,
    load_error: Option<String>,
    projects: Vec<ProjectRow>,
    selected: Option<String>,
    files: Vec<FileRow>,
    files_loading: bool,
    tree: FileTreeModel,
    new_name: TextEdit,
    subfolder: TextEdit,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    summaries: BTreeMap<String, DiagSummary>,
    modified: BTreeMap<String, Option<String>>,
    diag_rows: Vec<DiagRow>,
    diag_run: Option<Value>,
    check_cmd: TextEdit,
    /// What the server last said the command is: an edited field is left alone.
    check_loaded: String,
    check_busy: bool,
    open: Option<OpenFile>,
    confirm: Option<Confirm>,
    lsp: lsp::Lsp,
}

fn jobs_of(app: &mut App) -> &mut Jobs {
    &mut app.ui.projects.jobs
}

fn entered(app: &mut App, tx: &mut Tx) {
    let now = app.session.credentials.clone();
    let same = match (&app.ui.projects.owner, &now) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !same {
        app.ui.projects = State {
            owner: now,
            ..State::default()
        };
    }
    jobs::resume(app, tx, jobs_of);
    if !app.ui.projects.loaded && !app.ui.projects.loading {
        load::projects(app, tx);
    }
}

fn banner(k: &Kit, key: &str, value: &str, danger: bool, close: fn(&mut App)) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .role(if danger { "alert" } else { "status" })
        .items_center()
        .gap(12.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(if danger { k.c.danger.bg } else { k.c.layer_02 })
        .child(
            text(value.to_owned())
                .font(k.ty.ui)
                .color(if danger {
                    k.c.danger.fg
                } else {
                    k.c.text_base
                })
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Ghost)
                .on_press(close)
                .build(k),
        )
}

fn create_bar(k: &Kit, state: &State) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            col().grow(1.0).min_w(0.0).child(
                TextInput::new(&state.new_name)
                    .placeholder("New project folder, for example q4-invoices")
                    .label("New project folder")
                    .width(None)
                    .on_edit(|s: &mut App| &mut s.ui.projects.new_name)
                    .on_submit(|s: &mut App, tx| load::create(s, tx))
                    .build(k)
                    .key("project-name"),
            ),
        )
        .child(
            Button::new("Create project")
                .variant(ButtonVariant::Neutral)
                .disabled(state.busy)
                .on_press(|s: &mut App, tx: &mut Tx| load::create(s, tx))
                .build(k)
                .key("project-create"),
        )
}

fn confirm_dialog(k: &Kit, state: &State, layer: &mut Vec<El>) {
    let Some(confirm) = &state.confirm else {
        return;
    };
    let (title, detail, yes) = match confirm {
        Confirm::DeleteFile(path) => (
            "Delete this file?",
            format!("\"{path}\" will be removed from the project. This cannot be undone."),
            "Delete file",
        ),
        Confirm::Discard(_) => (
            "Discard unsaved changes?",
            "Your edits to the open file have not been saved.".to_owned(),
            "Discard changes",
        ),
    };
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut App| s.ui.projects.confirm = None)
                .build(k)
                .key("confirm-cancel"),
        )
        .child(
            Button::new(yes)
                .variant(ButtonVariant::Danger)
                .on_press(|s: &mut App, tx: &mut Tx| load::confirmed(s, tx))
                .build(k)
                .key("confirm-yes"),
        );
    Dialog::alert("project-confirm", title)
        .width(440.0)
        .child(col().w_full().px(16.0).py(8.0).child(widgets::muted(k, &detail)))
        .footer(footer)
        .on_close(|s: &mut App| s.ui.projects.confirm = None)
        .build(k, layer);
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let state = &s.ui.projects;
    let (width, height) = cx.window_size();
    let wide = width >= 1200.0;
    let actions = row()
        .gap(8.0)
        .items_center()
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Neutral)
                .leading(rune::icon(&icons::REFRESH, 16.0))
                .disabled(state.loading)
                .on_press(|s: &mut App, tx: &mut Tx| load::projects(s, tx))
                .build(k)
                .key("projects-refresh"),
        );
    let mut blocks = Vec::new();
    if let Some(error) = &state.load_error {
        blocks.push(
            banner(k, "projects-load-error", error, true, |s| {
                s.ui.projects.load_error = None
            }),
        );
    }
    if let Some(error) = &state.error {
        blocks.push(banner(k, "projects-error", error, true, |s| {
            s.ui.projects.error = None
        }));
    }
    if let Some(notice) = &state.notice {
        blocks.push(banner(k, "projects-notice", notice, false, |s| {
            s.ui.projects.notice = None
        }));
    }
    blocks.push(create_bar(k, state));
    if !state.loaded {
        if state.loading {
            blocks.push(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(widgets::muted(k, "Loading projects"))
                    .child(Skeleton::new().height(64.0).lines(3).build(k)),
            );
        }
    } else if state.projects.is_empty() {
        blocks.push(widgets::empty(
            k,
            &icons::FOLDER,
            "No projects yet",
            "Create a project folder above, or ask any bot in Chat to file attachments into a project.",
            None,
        ));
    } else {
        blocks.push(explorer::cards(k, state));
        blocks.push(explorer::breadcrumbs(k, state));
        if s.session.prefs.lsp_enabled {
            blocks.push(lsp::bar(k, state));
        }
        let pane_height = (height - 300.0).max(300.0);
        let mut work = row()
            .w_full()
            .items_start()
            .gap(12.0)
            .child(explorer::files(s, k, pane_height))
            .child(editor::pane(s, k, pane_height));
        if wide {
            work = work.child(col().w(288.0).child(problems::panel(s, k)));
            blocks.push(work);
        } else {
            blocks.push(work);
            blocks.push(problems::panel(s, k));
        }
    }
    confirm_dialog(k, state, layer);
    editor::conflict_dialog(k, state, layer);
    let body = widgets::page_with(
        k,
        "Projects",
        "Private server project folders with a file tree, a text editor and check results.",
        Some(actions),
        blocks,
    );
    body.key("projects-page").on_mount(entered)
}
