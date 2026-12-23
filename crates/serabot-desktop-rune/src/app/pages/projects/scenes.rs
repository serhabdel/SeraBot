//! Synthetic states of the Projects page.

use rune::TextEdit;
use serabot_desktop::projects::{DiagRow, FileRow, ProjectRow};
use serabot_desktop::session::Section;
use serde_json::json;

use super::editor::OpenFile;
use super::{Confirm, Next, State, load, problems};
use crate::app::{App, Scene, shell};

pub const SCENES: &[Scene] = &[
    ("projects", full),
    ("projects-empty", |app| {
        base(app);
        app.ui.projects.loaded = true;
    }),
    ("projects-loading", |app| {
        base(app);
        app.ui.projects.loading = true;
    }),
    ("projects-failed", |app| {
        base(app);
        app.ui.projects.load_error =
            Some("Could not load projects. The server did not answer.".to_owned());
    }),
    ("projects-editing", |app| {
        full(app);
        if let Some(open) = app.ui.projects.open.as_mut() {
            open.edit = TextEdit::new(format!("{SOURCE}// draft\n"));
        }
    }),
    ("projects-delete", |app| {
        full(app);
        app.ui.projects.confirm = Some(Confirm::DeleteFile("src/main.rs".to_owned()));
    }),
    ("projects-discard", |app| {
        full(app);
        app.ui.projects.confirm = Some(Confirm::Discard(Next::Close));
    }),
    ("projects-conflict", |app| {
        full(app);
        if let Some(open) = app.ui.projects.open.as_mut() {
            open.edit = TextEdit::new("mine\n");
            open.conflict = Some("theirs\n".to_owned());
        }
    }),
    ("projects-lsp", |app| {
        full(app);
        app.session.prefs.lsp_enabled = true;
    }),
];

pub const SOURCE: &str = "fn main() {\n    let beds = 4;\n    println!(\"Beds to prepare: {}\", beds);\n}\n";

fn base(app: &mut App) {
    shell::signed_in(app, Section::Projects);
    app.session.prefs.lsp_enabled = false;
    app.ui.projects = State::default();
}

fn file(path: &str, size: u64, mime: &str) -> FileRow {
    FileRow {
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        path: path.to_owned(),
        inbox_path: format!("projects/garden-tracker/{path}"),
        size_bytes: size,
        mime: mime.to_owned(),
        modified_at: Some("2026-03-02T09:30:00Z".to_owned()),
    }
}

fn full(app: &mut App) {
    base(app);
    let state = &mut app.ui.projects;
    state.loaded = true;
    state.projects = vec![
        ProjectRow {
            slug: "garden-tracker".to_owned(),
            file_count: 4,
            total_bytes: 18_400,
        },
        ProjectRow {
            slug: "seed-library-with-a-long-folder-name".to_owned(),
            file_count: 1,
            total_bytes: 900,
        },
    ];
    state.selected = Some("garden-tracker".to_owned());
    load::show_files(
        state,
        vec![
            file("Cargo.toml", 320, "text/plain"),
            file("src/main.rs", 1_840, "text/plain"),
            file("src/beds.rs", 960, "text/plain"),
            file("photos/greenhouse.png", 15_200, "image/png"),
        ],
    );
    state.open = Some(OpenFile::new("src/main.rs".to_owned(), SOURCE.to_owned()));
    state.tree.select("src/main.rs");
    state.check_cmd = TextEdit::new(r#"["cargo","check"]"#);
    state.diag_run = Some(json!({
        "status": "completed", "exit_code": 101,
        "finished_at": "2026-03-02T09:35:00Z",
    }));
    state.diag_rows = vec![
        DiagRow {
            file: "src/main.rs".to_owned(),
            line: Some(2),
            column: Some(9),
            severity: "warning".to_owned(),
            code: Some("unused_variables".to_owned()),
            message: "unused variable: `spare`".to_owned(),
        },
        DiagRow {
            file: "src/beds.rs".to_owned(),
            line: Some(14),
            column: Some(5),
            severity: "error".to_owned(),
            code: Some("E0308".to_owned()),
            message: "mismatched types: expected `u32`, found `&str`".to_owned(),
        },
    ];
    let summary = problems::summary(state, false);
    state
        .summaries
        .insert("garden-tracker".to_owned(), summary);
}
