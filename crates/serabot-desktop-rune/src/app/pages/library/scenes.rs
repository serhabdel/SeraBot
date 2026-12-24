//! Synthetic states of the Library.

use rune::Pixels;
use serabot_desktop::LibraryOnedriveStatus;
use serabot_desktop::bot_library::LibraryItem;
use serabot_desktop::preview::{DocBlockVisual, SheetVisual};
use serabot_desktop::session::Section;

use super::detail::{Confirm, Content, Detail, Viewer};
use super::preview::{Doc, Visual};
use super::{Collection, State, Thumb};
use crate::app::{App, Scene, shell};

pub const SCENES: &[Scene] = &[
    ("library", full),
    ("library-grid", |app| {
        full(app);
        app.session.prefs.library_view_mode = "grid".to_owned();
    }),
    ("library-empty", |app| {
        base(app);
        app.ui.library.loaded = true;
    }),
    ("library-loading", |app| {
        base(app);
        app.ui.library.loading = true;
    }),
    ("library-failed", |app| {
        base(app);
        app.ui.library.load_error =
            Some("Could not load the library. The server did not answer.".to_owned());
    }),
    ("library-uploading", |app| {
        full(app);
        app.ui.library.upload = Some(super::data::Upload {
            queue: Default::default(),
            total: 3,
            done: 1,
            failed: 0,
            current: "site-photo.png".to_owned(),
            notes: Vec::new(),
        });
    }),
    ("library-item", |app| {
        full(app);
        app.ui.library.detail = Some(Detail {
            id: hash(1),
            content: Some(Content::Ready(document())),
            raw: false,
            page: 0,
            zoom: 1.0,
        });
    }),
    ("library-sheet", |app| {
        full(app);
        app.ui.library.detail = Some(Detail {
            id: hash(2),
            content: Some(Content::Ready(sheet())),
            raw: false,
            page: 0,
            zoom: 1.0,
        });
    }),
    ("library-viewer", |app| {
        full(app);
        app.ui.library.viewer = Some(Viewer {
            id: hash(3),
            zoom: 1.0,
            content: Content::Ready(picture(640, 420)),
        });
    }),
    ("library-delete", |app| {
        full(app);
        app.ui.library.confirm = Some(Confirm {
            id: hash(1),
            name: "Planting plan".to_owned(),
            error: None,
        });
    }),
];

pub fn hash(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn base(app: &mut App) {
    shell::signed_in(app, Section::Library);
    app.session.prefs.library_view_mode = "list".to_owned();
    app.ui.library = State::default();
    app.ui.library.onedrive = Some(LibraryOnedriveStatus {
        mirror: true,
        folder: "SeraBot Library".to_owned(),
        connected: true,
    });
}

fn item(n: u8, kind: &str, file: &str, mime: &str, size: u64, day: &str) -> LibraryItem {
    LibraryItem {
        kind: kind.to_owned(),
        id: hash(n),
        tool: "doc_build".to_owned(),
        name: None,
        filename: Some(file.to_owned()),
        mime: Some(mime.to_owned()),
        size_bytes: Some(size),
        conversation_id: "c1".to_owned(),
        conversation_title: Some("Garden club planning".to_owned()),
        created_at: format!("{day}T09:30:00Z"),
    }
}

fn full(app: &mut App) {
    base(app);
    let today = super::jobs::today();
    let state = &mut app.ui.library;
    state.loaded = true;
    state.items = vec![
        item(
            1,
            "generated",
            "planting-plan.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            48_200,
            &today,
        ),
        item(
            2,
            "generated",
            "seed-budget-for-the-spring-season-with-every-supplier-quote.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            12_900,
            &today,
        ),
        item(
            3,
            "uploaded",
            "greenhouse.png",
            "image/png",
            820_000,
            "2026-03-02",
        ),
        item(
            4,
            "uploaded",
            "member-list.csv",
            "text/csv",
            2_100,
            "2026-03-01",
        ),
        item(
            5,
            "generated",
            "welcome-leaflet.pdf",
            "application/pdf",
            240_000,
            "2026-02-11",
        ),
    ];
    state.collections = vec![Collection {
        id: "col-1".to_owned(),
        name: "Spring".to_owned(),
        description: "Plans for the spring season".to_owned(),
    }];
    state.tags.insert(hash(1), vec!["col-1".to_owned()]);
    state
        .thumbs
        .insert(hash(3), Thumb::Ready(picture(240, 160)));
}

/// A flat drawing standing in for a photo.
fn picture(width: u32, height: u32) -> Pixels {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let ground = y > height * 2 / 3;
            let glass = (width / 4..width * 3 / 4).contains(&x) && y > height / 4 && !ground;
            let colour: [u8; 3] = if ground {
                [70, 110, 60]
            } else if glass {
                [180, 220, 215]
            } else {
                [120, 160, 210]
            };
            rgba.extend_from_slice(&colour);
            rgba.push(255);
        }
    }
    Pixels::from_rgba(width, height, rgba)
}

fn document() -> Doc {
    Doc {
        text: "Planting plan\nSow early beans in the second week of April.".to_owned(),
        truncated: false,
        visual: Visual::Docx(
            vec![
                DocBlockVisual::Heading {
                    level: 1,
                    text: "Planting plan".to_owned(),
                },
                DocBlockVisual::Paragraph {
                    text: "Sow early beans in the second week of April, once the soil has warmed."
                        .to_owned(),
                },
                DocBlockVisual::ListItem {
                    text: "Prepare two raised beds".to_owned(),
                    ordered: false,
                },
                DocBlockVisual::Table {
                    rows: vec![
                        vec!["Crop".to_owned(), "Week".to_owned()],
                        vec!["Beans".to_owned(), "15".to_owned()],
                    ],
                },
            ],
            Default::default(),
        ),
    }
}

fn sheet() -> Doc {
    let row = |a: &str, b: &str, c: &str| vec![a.to_owned(), b.to_owned(), c.to_owned()];
    let sheet = |name: &str| SheetVisual {
        name: name.to_owned(),
        range: "A1:C4".to_owned(),
        rows: vec![
            row("Item", "Packets", "Cost"),
            row("Beans", "6", "14.50"),
            row("Squash", "3", "9.00"),
            row("Lettuce", "8", "12.00"),
        ],
        truncated: true,
    };
    Doc {
        text: String::new(),
        truncated: false,
        visual: Visual::Sheets(vec![sheet("Seeds"), sheet("Tools")]),
    }
}
