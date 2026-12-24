//! Server calls of the Projects page.

use rune::{FileDialogOptions, Tx};
use rune_kit::FileTree;
use serabot_desktop::projects::summarize_diagnostics;
use serabot_desktop::projects::{self as api, parse_check_command, parse_diagnostics};
use serabot_desktop::projects::{FileRow, latest_modified_stamp, parse_files, parse_projects};
use serabot_desktop::session::Section;
use serde_json::Value;

use super::editor;
use super::{Confirm, FileTreeModel, Next, State, jobs, jobs_of, lsp};
use crate::app::App;

/// Other projects whose last check is fetched for their card.
const PREFETCH: usize = 8;

pub fn projects(app: &mut App, tx: &mut Tx) {
    if app.ui.projects.loading {
        return;
    }
    app.ui.projects.loading = true;
    app.ui.projects.load_error = None;
    jobs::with_credentials(app, tx, jobs_of, api::list, |app, result, tx| {
        let state = &mut app.ui.projects;
        state.loading = false;
        match result {
            Ok(value) => {
                state.loaded = true;
                state.projects = parse_projects(&value);
                let next = state
                    .selected
                    .clone()
                    .filter(|s| state.projects.iter().any(|p| &p.slug == s))
                    .or_else(|| state.projects.first().map(|p| p.slug.clone()));
                let others: Vec<String> = state
                    .projects
                    .iter()
                    .map(|p| p.slug.clone())
                    .filter(|s| next.as_deref() != Some(s.as_str()))
                    .take(PREFETCH)
                    .collect();
                match next {
                    Some(slug) => project(app, tx, slug),
                    None => reset_project(app, None),
                }
                for slug in others {
                    prefetch(app, tx, slug);
                }
            }
            Err(error) => {
                state.load_error = Some(format!("Could not load projects. {error}"));
            }
        }
    });
}

fn prefetch(app: &mut App, tx: &mut Tx, slug: String) {
    let wanted = slug.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::diagnostics(creds, &wanted),
        move |app, result, _| {
            if let Ok(value) = result {
                remember(&mut app.ui.projects, &slug, &value);
            }
        },
    );
}

/// Records a project's last check for its card.
fn remember(state: &mut State, slug: &str, value: &Value) {
    let (run, rows) = parse_diagnostics(value);
    let summary = summarize_diagnostics(run.as_ref(), &rows, false);
    if let Some(finished) = summary.finished_at.clone() {
        state
            .modified
            .entry(slug.to_owned())
            .or_insert(Some(finished));
    }
    state.summaries.insert(slug.to_owned(), summary);
}

/// Forgets everything that belonged to the previous project.
pub fn reset_project(app: &mut App, slug: Option<String>) {
    let state = &mut app.ui.projects;
    if state.selected == slug {
        return;
    }
    state.selected = slug;
    state.files.clear();
    state.tree = FileTreeModel::default();
    state.open = None;
    state.confirm = None;
    state.diag_rows.clear();
    state.diag_run = None;
    state.check_cmd.clear();
    state.check_loaded.clear();
    lsp::stop(&mut state.lsp);
    let root = std::mem::take(&mut state.lsp.root);
    let mut fresh = lsp::Lsp::default();
    fresh.root = root;
    state.lsp = fresh;
}

/// Loads the files, the last check and the check command of `slug`.
pub fn project(app: &mut App, tx: &mut Tx, slug: String) {
    reset_project(app, Some(slug.clone()));
    app.ui.projects.files_loading = true;
    let wanted = slug.clone();
    let asked = slug.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::list_files(creds, &asked),
        move |app, result, tx| {
            let state = &mut app.ui.projects;
            if state.selected.as_deref() != Some(wanted.as_str()) {
                return;
            }
            state.files_loading = false;
            match result {
                Ok(value) => {
                    let files = parse_files(&value);
                    state
                        .modified
                        .insert(wanted.clone(), latest_modified_stamp(&files));
                    show_files(state, files);
                    diagnostics(app, tx, wanted);
                }
                Err(error) => state.error = Some(format!("Could not list the files. {error}")),
            }
        },
    );
}

/// Builds the tree, keeping the open folders' cursor on the open file.
pub fn show_files(state: &mut State, files: Vec<FileRow>) {
    let mut tree = FileTree::new()
        .key("project-tree")
        .build(files.iter().map(|f| (f.path.clone(), f.clone())));
    tree.expand_all();
    if let Some(open) = &state.open {
        tree.select(&open.path);
    }
    state.tree = tree;
    state.files = files;
}

fn diagnostics(app: &mut App, tx: &mut Tx, slug: String) {
    let asked = slug.clone();
    let wanted = slug.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::diagnostics(creds, &asked),
        move |app, result, _| {
            let state = &mut app.ui.projects;
            if let Ok(value) = result {
                remember(state, &wanted, &value);
                if state.selected.as_deref() == Some(wanted.as_str()) {
                    let (run, rows) = parse_diagnostics(&value);
                    state.diag_run = run;
                    state.diag_rows = rows;
                }
            }
        },
    );
    let asked = slug.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::check_get(creds, &asked),
        move |app, result, _| {
            let state = &mut app.ui.projects;
            if state.selected.as_deref() != Some(slug.as_str()) {
                return;
            }
            if let Ok(value) = result {
                let command = value["command"]
                    .as_array()
                    .map(|args| serde_json::to_string(args).unwrap_or_else(|_| "[]".into()))
                    .unwrap_or_default();
                if state.check_cmd.text == state.check_loaded {
                    state.check_cmd = rune::TextEdit::new(command.clone());
                    state.check_loaded = command;
                }
            }
        },
    );
}

pub fn create(app: &mut App, tx: &mut Tx) {
    let name = app.ui.projects.new_name.text.trim().to_owned();
    if name.is_empty() {
        app.ui.projects.error = Some("Enter a project name before creating a folder.".to_owned());
        return;
    }
    if app.ui.projects.busy {
        return;
    }
    app.ui.projects.busy = true;
    app.ui.projects.error = None;
    app.ui.projects.notice = None;
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::create(creds, &name),
        |app, result, tx| {
            let state = &mut app.ui.projects;
            state.busy = false;
            match result {
                Ok(value) => {
                    state.new_name.clear();
                    if let Some(slug) = value["project"].as_str().map(str::to_owned) {
                        state.notice = Some(format!("Project \"{slug}\" ready."));
                        // Unsaved edits stay open; the new project is one press away.
                        if !editor::dirty(state) {
                            reset_project(app, Some(slug));
                        }
                    }
                    projects(app, tx);
                }
                Err(error) => state.error = Some(format!("Could not create the project. {error}")),
            }
        },
    );
}

/// Goes where the member asked, after asking about unsaved edits.
pub fn go(app: &mut App, tx: &mut Tx, next: Next) {
    if editor::dirty(&app.ui.projects) {
        let same_file = matches!(&next, Next::File(path, _)
            if app.ui.projects.open.as_ref().is_some_and(|o| &o.path == path));
        if !same_file {
            app.ui.projects.confirm = Some(Confirm::Discard(next));
            return;
        }
    }
    match next {
        Next::File(path, line) => editor::open(app, tx, path, line),
        Next::Project(slug) => project(app, tx, slug),
        Next::Close => app.ui.projects.open = None,
    }
}

pub fn confirmed(app: &mut App, tx: &mut Tx) {
    match app.ui.projects.confirm.take() {
        Some(Confirm::Discard(next)) => {
            app.ui.projects.open = None;
            go(app, tx, next);
        }
        Some(Confirm::DeleteFile(path)) => delete_file(app, tx, path),
        None => {}
    }
}

fn delete_file(app: &mut App, tx: &mut Tx, path: String) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    app.ui.projects.error = None;
    let gone = path.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::delete_file(creds, &slug, &path),
        move |app, result, tx| match result {
            Ok(_) => {
                let state = &mut app.ui.projects;
                state.notice = Some("File deleted.".to_owned());
                if state.open.as_ref().is_some_and(|o| o.path == gone) {
                    state.open = None;
                }
                projects(app, tx);
            }
            Err(error) => {
                app.ui.projects.error = Some(format!("Could not delete the file. {error}"));
            }
        },
    );
}

pub fn pick_upload(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Upload file to project".to_owned(),
        ..FileDialogOptions::default()
    };
    tx.open_file(options, |app: &mut App, result, tx: &mut Tx| match result {
        Ok(Some(path)) => upload(app, tx, path),
        Ok(None) => {}
        Err(error) => {
            app.ui.projects.error = Some(format!("Could not open the file picker. {error}"));
        }
    });
}

fn upload(app: &mut App, tx: &mut Tx, path: std::path::PathBuf) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
        app.ui.projects.error = Some("Invalid filename.".to_owned());
        return;
    };
    let folder = app.ui.projects.subfolder.text.trim().to_owned();
    app.ui.projects.busy = true;
    app.ui.projects.error = None;
    app.ui.projects.notice = None;
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| {
            let bytes = std::fs::read(&path).map_err(|e| format!("Could not read file: {e}"))?;
            let folder = (!folder.is_empty()).then_some(folder);
            api::upload(creds, &slug, &name, folder.as_deref(), &bytes)
        },
        |app, result, tx| {
            app.ui.projects.busy = false;
            match result {
                Ok(_) => {
                    app.ui.projects.notice = Some("File uploaded to project.".to_owned());
                    projects(app, tx);
                }
                Err(error) => app.ui.projects.error = Some(format!("Could not upload. {error}")),
            }
        },
    );
}

/// Puts a question about the file in the composer and goes to Chat.
pub fn ask_in_chat(app: &mut App, path: &str) {
    let Some(file) = app.ui.projects.files.iter().find(|f| f.path == path) else {
        return;
    };
    let line = format!("Please review `{}`: ", file.inbox_path);
    app.session.replace_composer(line);
    app.session.open_section(Section::Chat);
}

pub fn save_copy(tx: &mut Tx, path: &str) {
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    let options = FileDialogOptions {
        title: "Save a copy".to_owned(),
        file_name: Some(name),
        ..FileDialogOptions::default()
    };
    let path = path.to_owned();
    tx.save_file(
        options,
        move |app: &mut App, result, tx: &mut Tx| match result {
            Ok(Some(target)) => write_copy(app, tx, path, target),
            Ok(None) => {}
            Err(error) => {
                app.ui.projects.error = Some(format!("Could not open the save dialog. {error}"));
            }
        },
    );
}

fn write_copy(app: &mut App, tx: &mut Tx, path: String, target: std::path::PathBuf) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| {
            let bytes = api::download(creds, &slug, &path)?;
            std::fs::write(&target, bytes).map_err(|e| e.to_string())
        },
        move |app, result, _| match result {
            Ok(()) => app.ui.projects.notice = Some(format!("Saved {name}.")),
            Err(error) => app.ui.projects.error = Some(format!("Could not save {name}. {error}")),
        },
    );
}

pub fn run_check(app: &mut App, tx: &mut Tx) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    if app.ui.projects.check_busy {
        return;
    }
    let state = &mut app.ui.projects;
    state.check_busy = true;
    state.error = None;
    state.notice = None;
    let wanted = slug.clone();
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| {
            let ran = api::check_run(creds, &slug)?;
            let latest = api::diagnostics(creds, &slug).ok();
            Ok((ran, latest))
        },
        move |app, result, _| {
            let state = &mut app.ui.projects;
            state.check_busy = false;
            match result {
                Ok((ran, latest)) => {
                    let here = state.selected.as_deref() == Some(wanted.as_str());
                    if let Some(run) = ran.get("run").cloned() {
                        let summary = summarize_diagnostics(Some(&run), &[], false);
                        state.summaries.insert(wanted.clone(), summary);
                        if here {
                            state.diag_run = Some(run);
                        }
                    }
                    if let Some(value) = latest {
                        remember(state, &wanted, &value);
                        if here {
                            let (run, rows) = parse_diagnostics(&value);
                            state.diag_run = run;
                            state.diag_rows = rows;
                        }
                    }
                    state.notice = Some("Check finished.".to_owned());
                }
                Err(error) => state.error = Some(format!("Could not run the check. {error}")),
            }
        },
    );
}

pub fn save_check(app: &mut App, tx: &mut Tx) {
    let Some(slug) = app.ui.projects.selected.clone() else {
        return;
    };
    let typed = app.ui.projects.check_cmd.text.clone();
    let command = parse_check_command(&typed);
    if command.is_empty() {
        app.ui.projects.error =
            Some("Enter a check command, e.g. [\"cargo\",\"check\"].".to_owned());
        return;
    }
    app.ui.projects.check_busy = true;
    app.ui.projects.error = None;
    jobs::with_credentials(
        app,
        tx,
        jobs_of,
        move |creds| api::check_put(creds, &slug, &command),
        |app, result, _| {
            let state = &mut app.ui.projects;
            state.check_busy = false;
            match result {
                Ok(_) => {
                    state.check_loaded = state.check_cmd.text.clone();
                    state.notice = Some("Check command saved.".to_owned());
                }
                Err(error) => {
                    state.error = Some(format!("Could not save the check command. {error}"))
                }
            }
        },
    );
}
