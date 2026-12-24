use rune::Runtime;
use serabot_desktop::session::Theme;

use super::jobs::{NOT_SIGNED_IN, day_of};
use super::preview::{column_letters, is_image, is_previewable, parse_csv_rows};
use super::scenes::hash;
use super::{SCENES, data};
use crate::app::App;
use crate::app::shell::test_support::{press, renders, runtime, shows};

fn open(name: &str) -> Runtime<App> {
    let scene = SCENES.iter().find(|(n, _)| *n == name).expect("scene").1;
    runtime(scene, (1280.0, 820.0), Theme::Dark)
}

#[test]
fn the_page_draws() {
    renders(SCENES);
}

#[test]
fn deleting_asks_first() {
    let mut rt = open("library-item");
    press(&mut rt, "detail-delete");
    assert!(shows(&rt, "Delete this file?"));
    assert_eq!(rt.state.ui.library.items.len(), 5);
    press(&mut rt, "delete-cancel");
    assert!(rt.state.ui.library.confirm.is_none());
    assert!(rt.state.ui.library.detail.is_some());
}

#[test]
fn a_failed_delete_keeps_the_file_and_says_why() {
    let mut rt = open("library-delete");
    press(&mut rt, "delete-yes");
    let confirm = rt.state.ui.library.confirm.as_ref().expect("still open");
    assert!(
        confirm
            .error
            .as_deref()
            .is_some_and(|e| e.contains(NOT_SIGNED_IN))
    );
    assert_eq!(rt.state.ui.library.items.len(), 5);
}

#[test]
fn the_tabs_and_the_search_narrow_the_list() {
    let mut rt = open("library");
    press(&mut rt, "Uploaded");
    assert!(shows(&rt, "member-list.csv"));
    assert!(!shows(&rt, "planting-plan.docx"));
    rt.state.ui.library.search = rune::TextEdit::new("nothing like this");
    rt.invalidate();
    rt.frame(2.0);
    assert!(shows(&rt, "No files match these filters"));
    press(&mut rt, "library-reset");
    assert!(shows(&rt, "planting-plan.docx"));
}

#[test]
fn attaching_is_refused_for_a_full_composer() {
    let mut rt = open("library");
    rt.state.session.composer_files = vec![
        serabot_desktop::AttachmentInfo {
            id: String::new(),
            filename: String::new(),
            mime: String::new(),
            size_bytes: 0,
            is_image: false,
        };
        serabot_desktop::MAX_ATTACHMENTS
    ];
    press(&mut rt, &format!("attach-{}", hash(1)));
    assert!(!rt.state.ui.library.attaching);
    assert!(
        rt.state
            .session
            .toast_queue
            .iter()
            .any(|t| t.message.contains("already holds"))
    );
}

#[test]
fn a_row_opens_the_item_and_a_picture_opens_the_viewer() {
    let mut rt = open("library");
    press(&mut rt, &format!("row-{}", hash(4)));
    assert!(rt.state.ui.library.detail.is_some());
    rt.state.ui.library.detail = None;
    rt.frame(2.0);
    press(&mut rt, &format!("row-{}", hash(3)));
    assert!(rt.state.ui.library.viewer.is_some());
    press(&mut rt, "viewer-in");
    let zoom = rt.state.ui.library.viewer.as_ref().map(|v| v.zoom);
    assert_eq!(zoom, Some(1.25));
}

#[test]
fn upload_names_are_checked() {
    assert!(data::upload_name(std::path::Path::new("/tmp/notes.txt")).is_ok());
    assert!(data::upload_name(std::path::Path::new("/tmp/bad\u{7}.txt")).is_err());
}

#[test]
fn file_kinds() {
    assert!(is_image(Some("image/png"), "bin"));
    assert!(is_image(None, "jpg"));
    assert!(!is_image(Some("text/plain"), "jpg"));
    assert!(is_previewable(None, "xlsm"));
    assert!(!is_previewable(Some("application/zip"), "zip"));
}

#[test]
fn csv_quotes_and_limits() {
    let (rows, truncated) = parse_csv_rows("\r\na,\"b,c\",\"d\"\"e\"\r\n1,2,3\n", 10, 10);
    assert_eq!(rows[0], ["a", "b,c", "d\"e"]);
    assert_eq!(rows.len(), 2);
    assert!(!truncated);
    let (rows, truncated) = parse_csv_rows("a,b,c\n1,2,3\n", 1, 2);
    assert_eq!(rows, [["a", "b"]]);
    assert!(truncated);
}

#[test]
fn column_letters_and_dates() {
    assert_eq!(column_letters(0), "A");
    assert_eq!(column_letters(25), "Z");
    assert_eq!(column_letters(26), "AA");
    assert_eq!(day_of(0), "1970-01-01");
    assert_eq!(day_of(1_735_689_599), "2024-12-31");
}
