//! The text editor: open, edit, save, and what to do when the file changed on
//! the server meanwhile.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, Dialog, Kit, Spinner};
use serabot_desktop::projects::{self as api, FileRow, format_bytes, is_editable_file};

use super::{Confirm, Next, State, jobs, jobs_of, load, lsp};
use crate::app::{App, icons, widgets};

pub const EDITOR_KEY: &str = "project-editor";

pub struct OpenFile {
    pub path: String,
    /// The text as the server has it.
    pub original: String,
    pub edit: TextEdit,
    pub loading: bool,
    /// Why the file cannot be edited here.
    pub locked: Option<String>,
    pub saving: bool,
    pub status: Option<String>,
    /// The server's newer text, when a save found one.
    pub conflict: Option<String>,
}

impl OpenFile {
    pub fn new(path: String, text: String) -> OpenFile {
        OpenFile {
            path,
            edit: TextEdit::new(text.clone()),
            original: text,
            loading: false,
            locked: None,
            saving: false,
            status: None,
            conflict: None,
        }
    }

    pub fn dirty(&self) -> bool {
        !self.loading && self.locked.is_none() && self.edit.text != self.original
    }
}

pub fn dirty(state: &State) -> bool {
    state.open.as_ref().is_some_and(OpenFile::dirty)
}

/// Byte offset of the start of a 1-based line.
pub fn line_start(text: &str, line: u64) -> usize {
    if line <= 1 {
        return 0;
    }
    text.match_indices('\n')
        .nth(usize::try_from(line - 2).unwrap_or(usize::MAX))
        .map_or(text.len(), |(at, _)| at + 1)
}

fn jump(app: &mut App, tx: &mut Tx, line: u64) {
    if let Some(open) = app.ui.projects.open.as_mut() {
        let at = line_start(&open.edit.text, line);
        open.edit.set_caret(at);
        app.ui.projects.lsp.line = TextEdit::new(line.to_string());
        app.ui.projects.lsp.col = TextEdit::new("1");
        tx.focus(EDITOR_KEY, true);
    }
}

pub fn open(app: &mut App, tx: &mut Tx, path: String, line: Option<u64>) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    app.ui.projects.tree.select(&path);
    if app
        .ui
        .projects
        .open
        .as_ref()
        .is_some_and(|o| o.path == path)
    {
        if let Some(line) = line {
            jump(app, tx, line);
        }
        return;
    }
    let Some(file) = app.ui.projects.files.iter().find(|f| f.path == path) else {
        return;
    };
    let editable = is_editable_file(&file.mime, &file.name);
    let mut entry = OpenFile::new(path.clone(), String::new());
    if !editable {
        entry.locked = Some("This is a binary file and cannot be edited here.".to_owned());
        app.ui.projects.open = Some(entry);
        return;
    }
    entry.loading = true;
    app.ui.projects.open = Some(entry);
    app.ui.projects.lsp.forget_file();
    let asked = path.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::download(creds, &slug, &asked),
        move |app, result, tx| {
            let Some(open) = app.ui.projects.open.as_mut() else {
                return;
            };
            if open.path != path || !open.loading {
                return;
            }
            open.loading = false;
            match result {
                Ok(bytes) => {
                    match String::from_utf8(bytes) {
                        Ok(value) => *open = OpenFile::new(path.clone(), value),
                        Err(error) => {
                            let value = String::from_utf8_lossy(error.as_bytes()).into_owned();
                            *open = OpenFile::new(path.clone(), value);
                            open.locked = Some(
                                "This file is not valid UTF-8, so saving it here would damage it."
                                    .to_owned(),
                            );
                        }
                    }
                    lsp::opened(app, tx);
                    if let Some(line) = line {
                        jump(app, tx, line);
                    }
                }
                Err(error) => {
                    app.ui.projects.open = None;
                    app.ui.projects.error = Some(format!("Could not open the file. {error}"));
                }
            }
        },
    );
}

enum Saved {
    Done,
    Changed(String),
}

/// Saves the open file. Without `force` the server copy is read first, so a
/// change made elsewhere is not written over.
pub fn save(app: &mut App, tx: &mut Tx, force: bool) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    let Some(open) = app.ui.projects.open.as_mut() else {
        return;
    };
    if open.saving || open.locked.is_some() || (!force && !open.dirty()) {
        return;
    }
    open.saving = true;
    open.conflict = None;
    open.status = Some("Saving".to_owned());
    let path = open.path.clone();
    let content = open.edit.text.clone();
    let original = open.original.clone();
    let (asked, sent) = (path.clone(), content.clone());
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| {
            if !force {
                let now = api::download(creds, &slug, &asked)
                    .map_err(|e| format!("Could not check the server copy. {e}"))?;
                let now = String::from_utf8_lossy(&now).into_owned();
                if now != original && now != sent {
                    return Ok(Saved::Changed(now));
                }
            }
            api::write_file(creds, &slug, &asked, &sent)?;
            Ok(Saved::Done)
        },
        move |app, result, tx| {
            let state = &mut app.ui.projects;
            let Some(open) = state.open.as_mut().filter(|o| o.path == path) else {
                if let Err(error) = result {
                    state.error = Some(format!("Could not save {path}. {error}"));
                }
                return;
            };
            open.saving = false;
            match result {
                Ok(Saved::Done) => {
                    open.original = content;
                    open.status = Some("Saved.".to_owned());
                    lsp::changed(app, tx);
                    load::projects(app, tx);
                }
                Ok(Saved::Changed(now)) => {
                    open.status = Some("Not saved: the file changed on the server.".to_owned());
                    open.conflict = Some(now);
                }
                Err(error) => {
                    open.status = Some(format!("Save failed: {error}"));
                    state.error = Some(format!("Could not save the file. {error}"));
                }
            }
        },
    );
}

fn take_server_copy(app: &mut App) {
    if let Some(open) = app.ui.projects.open.as_mut()
        && let Some(now) = open.conflict.take()
    {
        open.edit = TextEdit::new(now.clone());
        open.original = now;
        open.status = Some("Loaded the server version.".to_owned());
    }
}

pub fn conflict_dialog(k: &Kit, state: &State, layer: &mut Vec<El>) {
    if state.open.as_ref().is_none_or(|o| o.conflict.is_none()) {
        return;
    }
    let close = |s: &mut App| {
        if let Some(open) = s.ui.projects.open.as_mut() {
            open.conflict = None;
        }
    };
    let footer = row()
        .w_full()
        .flex_wrap()
        .justify_end()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(close)
                .build(k)
                .key("conflict-cancel"),
        )
        .child(
            Button::new("Load server version")
                .variant(ButtonVariant::Neutral)
                .on_press(take_server_copy)
                .build(k)
                .key("conflict-reload"),
        )
        .child(
            Button::new("Overwrite with mine")
                .variant(ButtonVariant::Danger)
                .on_press(|s: &mut App, tx: &mut Tx| save(s, tx, true))
                .build(k)
                .key("conflict-overwrite"),
        );
    Dialog::alert("project-conflict", "This file changed on the server")
        .open(true)
        .width(480.0)
        .child(col().w_full().px(16.0).py(8.0).child(widgets::muted(
            k,
            "Someone or something saved a newer version after you opened it. Loading it discards your edits.",
        )))
        .footer(footer)
        .on_close(close)
        .build(k, layer);
}

fn file_actions(k: &Kit, path: &str) -> El {
    let (ask, copy, delete) = (path.to_owned(), path.to_owned(), path.to_owned());
    let button = |label: &str, key: &str| {
        Button::new(label)
            .variant(ButtonVariant::Ghost)
            .build(k)
            .key(key.to_owned())
    };
    row()
        .gap(4.0)
        .flex_wrap()
        .child(
            button("Ask in chat", "file-ask")
                .on_press(move |s: &mut App| load::ask_in_chat(s, &ask)),
        )
        .child(
            button("Save copy", "file-copy")
                .on_press(move |_: &mut App, tx: &mut Tx| load::save_copy(tx, &copy)),
        )
        .child(
            button("Delete", "file-delete").on_press(move |s: &mut App| {
                s.ui.projects.confirm = Some(Confirm::DeleteFile(delete.clone()))
            }),
        )
}

fn file_info(_k: &Kit, file: Option<&FileRow>) -> String {
    file.map_or_else(String::new, |f| {
        format!("{} · {}", format_bytes(f.size_bytes), f.mime)
    })
}

pub fn pane(s: &App, k: &Kit, height: f32) -> El {
    let state = &s.ui.projects;
    let frame = col().grow(1.0).min_w(0.0).gap(8.0);
    let Some(open) = &state.open else {
        return frame.h(height).child(widgets::empty(
            k,
            &icons::CODE,
            "Select a file to inspect or edit",
            "Pick a text or code file in the tree, or press a problem to jump to its line.",
            None,
        ));
    };
    let file = state.files.iter().find(|f| f.path == open.path);
    let badge = if open.saving {
        "Saving"
    } else if open.dirty() {
        "Unsaved"
    } else if open.locked.is_some() {
        "Read only"
    } else {
        "Saved"
    };
    let head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(open.path.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(text(badge).font(k.ty.small_medium).color(if open.dirty() {
            k.c.warning.fg
        } else {
            k.c.text_muted
        }))
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Submit)
                .disabled(!open.dirty() || open.saving)
                .on_press(|s: &mut App, tx: &mut Tx| save(s, tx, false))
                .build(k)
                .key("file-save"),
        )
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App, tx: &mut Tx| load::go(s, tx, Next::Close))
                .build(k)
                .key("file-close"),
        );
    let mut pane = frame.child(head).child(file_actions(k, &open.path));
    if let Some(status) = &open.status {
        pane = pane.child(widgets::muted(k, status));
    }
    if open.loading {
        return pane.child(
            col()
                .w_full()
                .h(height - 80.0)
                .items_center()
                .justify_center()
                .gap(8.0)
                .child(Spinner::new().build(k))
                .child(widgets::muted(k, "Opening file")),
        );
    }
    if let Some(reason) = &open.locked {
        pane = pane.child(widgets::muted(k, reason));
        if open.original.is_empty() {
            return pane.child(widgets::muted(k, &file_info(k, file)));
        }
    }
    let language = open
        .path
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_ascii_lowercase();
    pane.child(
        CodeEditor::new(&open.edit)
            .key(EDITOR_KEY)
            .label(format!("Contents of {}", open.path))
            .language(language)
            .width(None)
            .height((height - 80.0).max(200.0))
            .line_numbers(true)
            .read_only(open.locked.is_some())
            .reveal_caret_on_focus(true)
            .on_edit_opt(|s: &mut App| s.ui.projects.open.as_mut().map(|o| &mut o.edit))
            .on_change(|s: &mut App, tx| {
                if let Some(open) = s.ui.projects.open.as_mut() {
                    open.status = None;
                }
                lsp::changed(s, tx);
            })
            .build(k),
    )
}
