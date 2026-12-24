//! Library: every file the bots made plus the member's uploads.

mod browse;
mod data;
mod detail;
pub mod jobs;
mod preview;
mod scenes;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use rune::{Cx, El, Pixels, TextEdit, Tx};
use rune_kit::{Button, ButtonVariant, Kit};
use serabot_desktop::LibraryOnedriveStatus;
use serabot_desktop::bot_library::{self, DateFilter, KindFilter, LibraryItem, SortOrder};
use serabot_desktop::worker::Credentials;

pub use scenes::SCENES;

use crate::app::{App, icons, widgets};
use detail::{Confirm, Detail, Viewer};
use jobs::Jobs;

/// How many cards are drawn before "Show more".
const PAGE: usize = 60;

#[derive(Clone, Debug)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Clone)]
pub enum Thumb {
    Loading,
    Ready(Pixels),
    /// No picture to show: keep the file-type icon and do not ask again.
    Failed,
}

pub struct State {
    pub jobs: Jobs,
    owner: Option<Arc<Credentials>>,
    loaded: bool,
    loading: bool,
    load_error: Option<String>,
    items: Vec<LibraryItem>,
    onedrive: Option<LibraryOnedriveStatus>,
    collections: Vec<Collection>,
    /// Item id to the ids of the collections it is in.
    tags: HashMap<String, Vec<String>>,
    search: TextEdit,
    kind: KindFilter,
    date: DateFilter,
    sort: SortOrder,
    collection: Option<String>,
    shown: usize,
    upload: Option<data::Upload>,
    notice: Option<String>,
    error: Option<String>,
    attaching: bool,
    detail: Option<Detail>,
    viewer: Option<Viewer>,
    confirm: Option<Confirm>,
    deleting: bool,
    thumbs: HashMap<String, Thumb>,
    thumb_queue: VecDeque<String>,
    thumbs_in_flight: HashSet<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            jobs: Jobs::default(),
            owner: None,
            loaded: false,
            loading: false,
            load_error: None,
            items: Vec::new(),
            onedrive: None,
            collections: Vec::new(),
            tags: HashMap::new(),
            search: TextEdit::new(""),
            kind: KindFilter::default(),
            date: DateFilter::default(),
            sort: SortOrder::default(),
            collection: None,
            shown: PAGE,
            upload: None,
            notice: None,
            error: None,
            attaching: false,
            detail: None,
            viewer: None,
            confirm: None,
            deleting: false,
            thumbs: HashMap::new(),
            thumb_queue: VecDeque::new(),
            thumbs_in_flight: HashSet::new(),
        }
    }
}

fn jobs_of(app: &mut App) -> &mut Jobs {
    &mut app.ui.library.jobs
}

/// The items on screen: the shared rules plus the collection chip.
fn visible<'a>(state: &'a State, today: &str) -> Vec<&'a LibraryItem> {
    let mut items = bot_library::view(
        &state.items,
        state.kind,
        state.date,
        &state.search.text,
        state.sort,
        today,
    );
    if let Some(wanted) = &state.collection {
        items.retain(|item| {
            state
                .tags
                .get(&item.id)
                .is_some_and(|ids| ids.contains(wanted))
        });
    }
    items
}

/// First visit, a return to the page, or another account.
fn entered(app: &mut App, tx: &mut Tx) {
    let now = app.session.credentials.clone();
    let same = match (&app.ui.library.owner, &now) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !same {
        app.ui.library = State {
            owner: now,
            ..State::default()
        };
    }
    jobs::resume(app, tx, jobs_of);
    if !app.ui.library.loaded && !app.ui.library.loading {
        data::load(app, tx);
    }
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let state = &s.ui.library;
    let today = jobs::today();
    let actions = rune::row()
        .gap(8.0)
        .items_center()
        .child(
            Button::new(if state.loading {
                "Refreshing"
            } else {
                "Refresh"
            })
            .variant(ButtonVariant::Neutral)
            .leading(rune::icon(&icons::REFRESH, 16.0))
            .disabled(state.loading)
            .on_press(|s: &mut App, tx: &mut Tx| data::load(s, tx))
            .build(k)
            .key("library-refresh"),
        )
        .child(
            Button::new(if state.upload.is_some() {
                "Uploading"
            } else {
                "Upload"
            })
            .variant(ButtonVariant::Submit)
            .leading(rune::icon(&icons::UPLOAD, 16.0))
            .disabled(state.upload.is_some())
            .on_press(|_: &mut App, tx: &mut Tx| data::pick_uploads(tx))
            .build(k)
            .key("library-upload"),
        );
    let blocks = browse::blocks(s, k, &today);
    detail::overlays(s, k, cx, layer);
    widgets::page_with(
        k,
        "Library",
        "Every file your bots made in any chat, plus files you upload here.",
        Some(actions),
        blocks,
    )
    .key("library-page")
    .on_mount(entered)
}
