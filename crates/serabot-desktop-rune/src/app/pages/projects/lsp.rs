//! The opt-in local rust-analyzer (desktop only, off unless turned on in
//! Settings). Edits it proposes are written through the project file API.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{El, FileDialogOptions, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};
use serabot_desktop::lsp::{LspClient, LspDiagnostic, LspLocation, WorkspaceEditPreview};
use serabot_desktop::projects::{self as api, DiagRow};

use super::editor::OpenFile;
use super::{Next, State, jobs, jobs_of, load};
use crate::app::{App, widgets};

pub struct Lsp {
    pub root: TextEdit,
    pub client: Option<Arc<LspClient>>,
    version: i64,
    pub line: TextEdit,
    pub col: TextEdit,
    rename: TextEdit,
    hover: Option<String>,
    refs: Vec<LspLocation>,
    preview: Option<WorkspaceEditPreview>,
    diags: Vec<DiagRow>,
    busy: bool,
    status: Option<String>,
}

impl Default for Lsp {
    fn default() -> Self {
        Lsp {
            root: TextEdit::new(""),
            client: None,
            version: 1,
            line: TextEdit::new("1"),
            col: TextEdit::new("1"),
            rename: TextEdit::new(""),
            hover: None,
            refs: Vec::new(),
            preview: None,
            diags: Vec::new(),
            busy: false,
            status: None,
        }
    }
}

impl Lsp {
    pub fn live_diags(&self) -> &[DiagRow] {
        if self.client.is_some() {
            &self.diags
        } else {
            &[]
        }
    }

    /// Drops what belonged to the previously open file.
    pub fn forget_file(&mut self) {
        self.hover = None;
        self.refs.clear();
        self.preview = None;
        self.version = 1;
    }
}

/// Stops rust-analyzer off the UI thread.
pub fn stop(lsp: &mut Lsp) {
    if let Some(client) = lsp.client.take() {
        let _ = std::thread::Builder::new()
            .name("serabot-lsp-stop".into())
            .spawn(move || client.shutdown());
    }
}

fn rows(diags: Vec<LspDiagnostic>) -> Vec<DiagRow> {
    diags
        .into_iter()
        .map(|d| DiagRow {
            file: d.file,
            line: Some(u64::from(d.line)),
            column: Some(u64::from(d.column)),
            severity: d.severity,
            code: d.code,
            message: d.message,
        })
        .collect()
}

/// A 1-based position typed by the member, as a 0-based one.
pub fn zero_based(raw: &str) -> u32 {
    raw.trim().parse::<u32>().unwrap_or(1).saturating_sub(1)
}

/// The open `.rs` file and the client, when both are there.
fn current(app: &App) -> Option<(Arc<LspClient>, String, String)> {
    let state = &app.ui.projects;
    let client = state.lsp.client.clone()?;
    let open: &OpenFile = state.open.as_ref()?;
    (open.path.ends_with(".rs") && !open.loading)
        .then(|| (client, open.path.clone(), open.edit.text.clone()))
}

/// Runs a request against the client and hands the answer back.
fn ask<T: Send + 'static>(
    app: &mut App,
    tx: &mut Tx,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&mut State, T) + Send + 'static,
    failed: &'static str,
) {
    jobs::spawn(app, tx, jobs_of, work, move |app, result, _| {
        let state = &mut app.ui.projects;
        state.lsp.busy = false;
        match result {
            Ok(value) => done(state, value),
            Err(error) => state.lsp.status = Some(format!("{failed}: {error}")),
        }
    });
}

pub fn opened(app: &mut App, tx: &mut Tx) {
    let Some((client, path, content)) = current(app) else {
        return;
    };
    ask(
        app,
        tx,
        move || {
            client.did_open(&path, &content)?;
            Ok(client.all_diagnostics())
        },
        |state, diags| state.lsp.diags = rows(diags),
        "LSP open failed",
    );
}

pub fn changed(app: &mut App, tx: &mut Tx) {
    let Some((client, path, content)) = current(app) else {
        return;
    };
    app.ui.projects.lsp.version += 1;
    let version = app.ui.projects.lsp.version;
    ask(
        app,
        tx,
        move || {
            client.did_change(&path, version, &content)?;
            Ok(client.all_diagnostics())
        },
        |state, diags| state.lsp.diags = rows(diags),
        "LSP sync failed",
    );
}

pub fn connect(app: &mut App, tx: &mut Tx) {
    let root = app.ui.projects.lsp.root.text.trim().to_owned();
    if root.is_empty() {
        app.ui.projects.lsp.status =
            Some("Enter the local Rust workspace folder first.".to_owned());
        return;
    }
    if app.ui.projects.lsp.busy {
        return;
    }
    let binary = app
        .session
        .prefs
        .rust_analyzer_path
        .clone()
        .map(PathBuf::from);
    app.ui.projects.lsp.busy = true;
    app.ui.projects.lsp.status = Some("Starting rust-analyzer".to_owned());
    let open = app
        .ui
        .projects
        .open
        .as_ref()
        .filter(|o| o.path.ends_with(".rs") && !o.loading)
        .map(|o| (o.path.clone(), o.edit.text.clone()));
    let asked = app.ui.projects.selected.clone();
    ask(
        app,
        tx,
        move || {
            let client = LspClient::start(binary.as_deref(), Path::new(&root))?;
            if let Some((path, content)) = open {
                client.did_open(&path, &content)?;
            }
            let diags = client.all_diagnostics();
            Ok((Arc::new(client), diags))
        },
        move |state, (client, diags)| {
            state.lsp.client = Some(client);
            if state.selected != asked {
                stop(&mut state.lsp);
                return;
            }
            state.lsp.diags = rows(diags);
            state.lsp.status = Some("rust-analyzer connected.".to_owned());
        },
        "LSP start failed",
    );
}

fn disconnect(app: &mut App) {
    let lsp = &mut app.ui.projects.lsp;
    stop(lsp);
    lsp.forget_file();
    lsp.diags.clear();
    lsp.status = Some("rust-analyzer disconnected.".to_owned());
}

fn refresh(app: &mut App, tx: &mut Tx) {
    let Some(client) = app.ui.projects.lsp.client.clone() else {
        return;
    };
    ask(
        app,
        tx,
        move || Ok(client.all_diagnostics()),
        |state, diags| {
            state.lsp.status = Some(format!("{} live LSP diagnostics.", diags.len()));
            state.lsp.diags = rows(diags);
        },
        "LSP refresh failed",
    );
}

/// Client, file and the typed position, for hover, definition and references.
fn position(app: &mut App) -> Option<(Arc<LspClient>, String, u32, u32)> {
    let (client, path, _) = current(app)?;
    let lsp = &mut app.ui.projects.lsp;
    if lsp.busy {
        return None;
    }
    lsp.busy = true;
    lsp.status = None;
    Some((
        client,
        path,
        zero_based(&lsp.line.text),
        zero_based(&lsp.col.text),
    ))
}

fn hover(app: &mut App, tx: &mut Tx) {
    let Some((client, path, line, column)) = position(app) else {
        return;
    };
    ask(
        app,
        tx,
        move || client.hover(&path, line, column),
        |state, found| {
            if found.is_none() {
                state.lsp.status = Some("No hover info at position.".to_owned());
            }
            state.lsp.hover = found;
        },
        "Hover failed",
    );
}

fn definition(app: &mut App, tx: &mut Tx) {
    let Some((client, path, line, column)) = position(app) else {
        return;
    };
    jobs::spawn(
        app,
        tx,
        jobs_of,
        move || client.definition(&path, line, column),
        |app, result, tx| {
            app.ui.projects.lsp.busy = false;
            match result {
                Ok(found) => match found.as_slice() {
                    [] => {
                        app.ui.projects.lsp.status = Some("No definition found.".to_owned());
                    }
                    [first, ..] => {
                        let next = Next::File(first.file.clone(), Some(u64::from(first.line)));
                        app.ui.projects.lsp.refs = if found.len() > 1 {
                            found.clone()
                        } else {
                            Vec::new()
                        };
                        load::go(app, tx, next);
                    }
                },
                Err(error) => {
                    app.ui.projects.lsp.status = Some(format!("Definition failed: {error}"));
                }
            }
        },
    );
}

fn references(app: &mut App, tx: &mut Tx) {
    let Some((client, path, line, column)) = position(app) else {
        return;
    };
    ask(
        app,
        tx,
        move || client.references(&path, line, column),
        |state, found| {
            state.lsp.status = Some(format!("{} reference(s).", found.len()));
            state.lsp.refs = found;
        },
        "References failed",
    );
}

fn preview_rename(app: &mut App, tx: &mut Tx) {
    let Some((_, _, buffer)) = current(app) else {
        return;
    };
    let new_name = app.ui.projects.lsp.rename.text.trim().to_owned();
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    let Some(creds) = app.session.credentials.clone() else {
        app.ui.projects.lsp.status = Some(jobs::NOT_SIGNED_IN.to_owned());
        return;
    };
    if new_name.is_empty() {
        app.ui.projects.lsp.status = Some("Enter the new symbol name first.".to_owned());
        return;
    }
    let Some((client, rel, line, column)) = position(app) else {
        return;
    };
    ask(
        app,
        tx,
        move || {
            client.rename_preview(&rel, line, column, &new_name, |target| {
                if target == rel {
                    return Ok(buffer.clone());
                }
                let bytes = api::download(&creds, &slug, target)?;
                String::from_utf8(bytes).map_err(|_| format!("File '{target}' is not valid UTF-8."))
            })
        },
        |state, preview| {
            if preview.files.is_empty() {
                state.lsp.status = Some("No rename edits produced.".to_owned());
                state.lsp.preview = None;
            } else {
                state.lsp.status = Some("Review rename edits below before applying.".to_owned());
                state.lsp.preview = Some(preview);
            }
        },
        "Rename preview failed",
    );
}

fn apply_rename(app: &mut App, tx: &mut Tx) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    let Some(preview) = app.ui.projects.lsp.preview.clone() else {
        return;
    };
    if app.ui.projects.lsp.busy {
        return;
    }
    app.ui.projects.lsp.busy = true;
    let edits = preview.files.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| {
            for item in &edits {
                api::write_file(creds, &slug, &item.rel_path, &item.updated)?;
            }
            Ok(())
        },
        move |app, result, tx| {
            app.ui.projects.lsp.busy = false;
            if let Err(error) = result {
                app.ui.projects.lsp.status = Some(format!("Apply rename failed: {error}"));
                return;
            }
            let client = app.ui.projects.lsp.client.clone();
            for item in &preview.files {
                if let Some(open) = app.ui.projects.open.as_mut()
                    && open.path == item.rel_path
                {
                    open.edit = TextEdit::new(item.updated.clone());
                    open.original = item.updated.clone();
                }
                if item.rel_path.ends_with(".rs")
                    && let Some(client) = client.clone()
                {
                    app.ui.projects.lsp.version += 1;
                    let version = app.ui.projects.lsp.version;
                    let (path, content) = (item.rel_path.clone(), item.updated.clone());
                    jobs::spawn(
                        app,
                        tx,
                        jobs_of,
                        move || client.did_change(&path, version, &content),
                        |_, _, _| {},
                    );
                }
            }
            app.ui.projects.lsp.preview = None;
            app.ui.projects.lsp.status =
                Some("Rename edits applied via project file API.".to_owned());
            load::projects(app, tx);
        },
    );
}

fn browse(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Local Rust workspace folder".to_owned(),
        ..FileDialogOptions::default()
    };
    tx.open_folder(options, |app: &mut App, result, _| match result {
        Ok(Some(path)) => {
            app.ui.projects.lsp.root = TextEdit::new(path.display().to_string());
        }
        Ok(None) => {}
        Err(error) => {
            app.ui.projects.lsp.status = Some(format!("Could not open the folder picker. {error}"));
        }
    });
}

fn button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    on: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .disabled(disabled)
        .on_press(on)
        .build(k)
        .key(key.to_owned())
}

fn field(
    k: &Kit,
    key: &str,
    label: &str,
    edit: &TextEdit,
    width: f32,
    lens: impl for<'a> Fn(&'a mut App) -> &'a mut TextEdit + 'static,
) -> El {
    TextInput::new(edit)
        .label(label)
        .placeholder(label)
        .width(Some(width))
        .on_edit(lens)
        .build(k)
        .key(key.to_owned())
}

pub fn bar(k: &Kit, state: &State) -> El {
    let lsp = &state.lsp;
    let title = if lsp.client.is_some() {
        format!("LSP connected ({} diag)", lsp.diags.len())
    } else {
        "Rust LSP (opt-in)".to_owned()
    };
    let mut line = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_base));
    if lsp.client.is_none() {
        line = line
            .child(field(
                k,
                "lsp-root",
                "Local workspace folder",
                &lsp.root,
                260.0,
                |s| &mut s.ui.projects.lsp.root,
            ))
            .child(button(k, "lsp-browse", "Browse", lsp.busy, |_, tx| {
                browse(tx)
            }))
            .child(button(k, "lsp-connect", "Connect LSP", lsp.busy, connect));
    } else {
        line = line
            .child(button(
                k,
                "lsp-disconnect",
                "Disconnect",
                lsp.busy,
                |s, _| disconnect(s),
            ))
            .child(button(
                k,
                "lsp-refresh",
                "Refresh diagnostics",
                lsp.busy,
                refresh,
            ));
    }
    let mut bar = col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(k.radius.lg)
        .border(1.0, k.c.border_weak)
        .child(line);
    let rust_open = state
        .open
        .as_ref()
        .is_some_and(|o| o.path.ends_with(".rs") && !o.loading);
    if lsp.client.is_some() && rust_open {
        bar = bar.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(widgets::muted(k, "Line and column"))
                .child(field(k, "lsp-line", "Line", &lsp.line, 72.0, |s| {
                    &mut s.ui.projects.lsp.line
                }))
                .child(field(k, "lsp-col", "Column", &lsp.col, 72.0, |s| {
                    &mut s.ui.projects.lsp.col
                }))
                .child(button(k, "lsp-hover", "Hover", lsp.busy, hover))
                .child(button(
                    k,
                    "lsp-definition",
                    "Definition",
                    lsp.busy,
                    definition,
                ))
                .child(button(
                    k,
                    "lsp-references",
                    "References",
                    lsp.busy,
                    references,
                ))
                .child(field(
                    k,
                    "lsp-rename",
                    "New symbol name",
                    &lsp.rename,
                    180.0,
                    |s| &mut s.ui.projects.lsp.rename,
                ))
                .child(button(
                    k,
                    "lsp-preview",
                    "Preview rename",
                    lsp.busy,
                    preview_rename,
                )),
        );
    }
    if let Some(status) = &lsp.status {
        bar = bar.child(widgets::muted(k, status));
    }
    if let Some(value) = &lsp.hover {
        bar = bar
            .child(
                text(value.clone())
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .wrap(),
            )
            .child(button(
                k,
                "lsp-hover-close",
                "Close hover",
                false,
                |s, _| s.ui.projects.lsp.hover = None,
            ));
    }
    for (i, place) in lsp.refs.iter().take(50).enumerate() {
        let next = Next::File(place.file.clone(), Some(u64::from(place.line)));
        bar = bar.child(
            Button::new(format!("{}:{}:{}", place.file, place.line, place.column))
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut App, tx: &mut Tx| load::go(s, tx, next.clone()))
                .build(k)
                .key(format!("lsp-ref-{i}")),
        );
    }
    if let Some(preview) = &lsp.preview {
        for file in &preview.files {
            bar = bar.child(widgets::muted(
                k,
                &format!("{} ({} edits)", file.rel_path, file.edits_count),
            ));
        }
        bar = bar.child(
            row()
                .gap(8.0)
                .child(button(k, "lsp-cancel", "Cancel", lsp.busy, |s, _| {
                    s.ui.projects.lsp.preview = None
                }))
                .child(button(
                    k,
                    "lsp-apply",
                    "Apply rename",
                    lsp.busy,
                    apply_rename,
                )),
        );
    }
    bar
}
