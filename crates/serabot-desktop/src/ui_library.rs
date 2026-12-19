//! The Library page (0.74.9): one cross-chat list of every file a bot made
//! (`generated`) plus the member's own uploads (`uploaded`), with tabs, search,
//! date and sort filters, an upload button, and a per-item dialog. The server
//! mirrors each file to the member's own OneDrive when it is connected.
//!
//! 0.74.9 adds a Grid/List toggle with real image thumbnails, a full image
//! viewer (zoom, prev/next), in-app previews for decks and workbooks via
//! `GET /v1/library/preview-doc` (falling back to the artifact preview
//! endpoint when that route is not shipped yet), PDF preview through the
//! existing PreviewDock, and "Open with default app" on every item.

use std::collections::{BTreeSet, HashMap};

use dioxus::prelude::*;
use serabot_desktop::LibraryDocPreview;
use serabot_desktop::LibraryOnedriveStatus;
use serabot_desktop::bot_library::{self as lib, DateFilter, KindFilter, SortOrder};
use serabot_desktop::preview::{
    ArtifactPreview, PreviewContent, PreviewVisual, SheetVisual, SlideVisual,
};
use serabot_desktop::session::{Session, humanize_label};
use serabot_desktop::{CollectionMember, DocCollection, IndexedDocument};

use crate::ui::{Icon, stamp, today_date};
use crate::ui_files::{NativePdfViewer, RichDocxView, RichPptxView, RichXlsxView, file_icon_src};

/// Most thumbnails fetched for one grid render. Past this, cards show the
/// type badge until the member narrows the filters.
const MAX_GRID_THUMBS: usize = 48;
/// Images above this size do not get an automatic grid thumbnail.
const MAX_THUMBNAIL_IMAGE_BYTES: u64 = 25 * 1024 * 1024;
/// Most plain-text preview characters shown in the dialog.
const MAX_PREVIEW_TEXT_SHOWN: usize = 32_000;
/// Most CSV rows / columns shown in the table preview.
const MAX_CSV_ROWS_SHOWN: usize = 200;
const MAX_CSV_COLS_SHOWN: usize = 30;

/// Run one API job on a dedicated thread, like the mail window's jobs.
async fn run_library_job<T, F>(session: Signal<Session>, job: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&serabot_desktop::ApiClient) -> Result<T, serabot_desktop::ApiError> + Send + 'static,
{
    let Some(creds) = session.read().credentials.clone() else {
        return Err("Not signed in.".to_owned());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    if let Err(err) = std::thread::Builder::new()
        .name("serabot-library".into())
        .spawn(move || {
            let res = serabot_desktop::ApiClient::new(creds.endpoint.clone(), creds.token.clone())
                .and_then(|client| job(&client))
                .map_err(|e| e.to_string());
            let _ = tx.send(res);
        })
    {
        return Err(format!("Could not start request thread: {err}"));
    }
    rx.await
        .map_err(|_| "Request thread exited unexpectedly.".to_owned())?
}

/// A library item's collections as `(collection id, collection name)` pairs,
/// keyed by the item id (0.75.4).
type ItemCollections = HashMap<String, Vec<(String, String)>>;

/// Build the map from a Library item id to the collections it belongs to.
///
/// A Library item's `id` is the artifact hash — the SHA-256 of the file bytes —
/// which is also the `sha256` of the indexed RAG document built from the same
/// file. A collection member, though, names the document by its own `id`. So an
/// item matches a collection when its id equals a member document's `id` or that
/// document's `sha256`; both keys are entered so either id space resolves.
fn build_item_collections(
    collections: &[DocCollection],
    documents: &[IndexedDocument],
    memberships: &HashMap<String, Vec<CollectionMember>>,
) -> ItemCollections {
    let doc_sha: HashMap<&str, &str> = documents
        .iter()
        .map(|doc| (doc.id.as_str(), doc.sha256.as_str()))
        .collect();
    let mut map: ItemCollections = HashMap::new();
    for collection in collections {
        let Some(members) = memberships.get(&collection.id) else {
            continue;
        };
        for member in members {
            let mut keys = vec![member.document_id.clone()];
            if let Some(sha) = doc_sha.get(member.document_id.as_str())
                && !sha.is_empty()
            {
                keys.push((*sha).to_owned());
            }
            for key in keys {
                let entry = map.entry(key).or_default();
                if !entry.iter().any(|(id, _)| *id == collection.id) {
                    entry.push((collection.id.clone(), collection.name.clone()));
                }
            }
        }
    }
    map
}

/// Fetch the member's collections and build the item→collections map. Runs on
/// the library job thread; a failure leaves the map empty so the Library still
/// renders without tags.
async fn fetch_item_collections(
    session: Signal<Session>,
) -> Result<(Vec<DocCollection>, ItemCollections), String> {
    run_library_job(session, |client| {
        let collections = client.list_collections()?;
        let documents = client.list_indexed_documents().unwrap_or_default();
        let mut memberships: HashMap<String, Vec<CollectionMember>> = HashMap::new();
        for collection in &collections {
            if let Ok(members) = client.list_collection_documents(&collection.id) {
                memberships.insert(collection.id.clone(), members);
            }
        }
        let map = build_item_collections(&collections, &documents, &memberships);
        Ok((collections, map))
    })
    .await
}

/// Native file picker for library uploads. The library takes any file type up
/// to the server's artifact ceiling; names and sizes are checked before any
/// bytes are read.
#[cfg(windows)]
fn pick_library_files() -> Vec<Result<(String, Vec<u8>), String>> {
    let Some(paths) = rfd::FileDialog::new()
        .set_title("Add to Library")
        .pick_files()
    else {
        return Vec::new();
    };
    paths
        .into_iter()
        .take(8)
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_owned();
            if name.trim().is_empty()
                || name.len() > 255
                || name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\'))
            {
                return Err(format!("{name}: this file name cannot be used."));
            }
            let size = std::fs::metadata(&path)
                .map_err(|_| format!("{name}: could not read the file."))?
                .len();
            if size == 0 || size > serabot_desktop::MAX_LIBRARY_FILE_BYTES as u64 {
                return Err(format!(
                    "{name}: library files must be between 1 byte and 100 MB."
                ));
            }
            let bytes =
                std::fs::read(&path).map_err(|_| format!("{name}: could not read the file."))?;
            Ok((name, bytes))
        })
        .collect()
}

#[cfg(not(windows))]
fn pick_library_files() -> Vec<Result<(String, Vec<u8>), String>> {
    vec![Err("Uploads need the Windows app.".into())]
}

/// Whether the item is an image (MIME first, extension as a fallback).
fn is_image(item: &lib::LibraryItem) -> bool {
    if let Some(mime) = item.mime.as_deref() {
        let mime = mime.trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            return true;
        }
        if !mime.is_empty() {
            return false;
        }
    }
    matches!(
        item.extension().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg"
    )
}

/// Whether the item is a PDF.
fn is_pdf(item: &lib::LibraryItem) -> bool {
    item.extension() == "pdf"
        || item
            .mime
            .as_deref()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/pdf"))
}

/// Whether the item's id is an artifact hash the preview/thumbnail routes
/// accept. Library ids are artifact hashes for generated and uploaded items
/// alike (the server sends `row.hash` as `id`).
fn valid_hash(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A small thumbnail for one image, as a data URL for an `<img>`.
///
/// The thumbnail route needs the bearer token, which a bare `<img src>`
/// cannot carry, so the bytes are fetched through the authenticated client
/// and rendered as a data URL. `GET /v1/library/thumbnail?hash=...&w=320`
/// is tried first; when the server has not shipped it yet (404) the
/// artifact preview endpoint's image is used instead.
async fn fetch_thumb(session: Signal<Session>, hash: String) -> Option<String> {
    let thumb_hash = hash.clone();
    if let Ok(Some((mime, bytes))) =
        run_library_job(session, move |c| c.library_thumbnail(&thumb_hash, 320)).await
    {
        let mime = mime.trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            return Some(serabot_desktop::avatars::preview_data_url(&mime, &bytes));
        }
    }
    let preview_hash = hash.clone();
    match run_library_job(session, move |c| c.artifact_preview(&preview_hash)).await {
        Ok(Some(preview)) => match preview.render() {
            Some(PreviewContent::Image(url)) => Some(url),
            _ => None,
        },
        _ => None,
    }
}

/// The full-size image for the viewer, as a data URL: the artifact preview
/// first, the (larger) server thumbnail as a fallback.
async fn fetch_full_image(session: Signal<Session>, hash: String) -> Option<String> {
    let preview_hash = hash.clone();
    if let Ok(Some(preview)) =
        run_library_job(session, move |c| c.artifact_preview(&preview_hash)).await
        && let Some(PreviewContent::Image(url)) = preview.render()
    {
        return Some(url);
    }
    let thumb_hash = hash.clone();
    if let Ok(Some((mime, bytes))) =
        run_library_job(session, move |c| c.library_thumbnail(&thumb_hash, 1024)).await
    {
        let mime = mime.trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            return Some(serabot_desktop::avatars::preview_data_url(&mime, &bytes));
        }
    }
    None
}

/// List or grid layout for the items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ViewMode {
    #[default]
    List,
    Grid,
}

impl ViewMode {
    const ALL: [Self; 2] = [Self::List, Self::Grid];

    fn from_pref(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "grid" => Self::Grid,
            _ => Self::List,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Grid => "grid",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::List => "List",
            Self::Grid => "Grid",
        }
    }
}

/// The image viewer overlay: which filtered images it steps through, where
/// it is, and the zoom percent.
#[derive(Clone, Debug)]
struct ViewerState {
    items: Vec<lib::LibraryItem>,
    index: usize,
    zoom: u32,
}

fn viewer_step(mut viewer: Signal<Option<ViewerState>>, delta: isize) {
    let mut guard = viewer.write();
    let Some(state) = guard.as_mut() else {
        return;
    };
    let len = state.items.len();
    if len == 0 {
        return;
    }
    let next = (state.index as isize + delta).rem_euclid(len as isize);
    state.index = next as usize;
}

fn viewer_zoom(mut viewer: Signal<Option<ViewerState>>, delta: i32) {
    if let Some(state) = viewer.write().as_mut() {
        state.zoom = (state.zoom as i32 + delta).clamp(25, 400) as u32;
    }
}

fn viewer_zoom_reset(mut viewer: Signal<Option<ViewerState>>) {
    if let Some(state) = viewer.write().as_mut() {
        state.zoom = 100;
    }
}

fn open_viewer(
    mut viewer: Signal<Option<ViewerState>>,
    images: &[lib::LibraryItem],
    item: &lib::LibraryItem,
) {
    let index = images
        .iter()
        .position(|candidate| candidate.id == item.id)
        .unwrap_or(0);
    viewer.set(Some(ViewerState {
        items: images.to_vec(),
        index,
        zoom: 100,
    }));
}

/// Download an artifact by hash and attach it to the active conversation's
/// composer (`POST /v1/conversations/{id}/attachments`), then navigate to Chat.
fn attach_item_to_chat(
    mut session: Signal<Session>,
    item: lib::LibraryItem,
    mut attaching: Signal<Option<String>>,
    mut error: Signal<Option<String>>,
    mut selected: Signal<Option<lib::LibraryItem>>,
) {
    if attaching.read().is_some() {
        return;
    }
    if !valid_hash(&item.id) {
        error.set(Some("This file has no artifact hash to attach.".into()));
        return;
    }
    let conversation = {
        let s = session.read();
        if s.composer_files.len() >= serabot_desktop::MAX_ATTACHMENTS {
            error.set(Some(format!(
                "The active chat already holds {} files. Remove one first.",
                serabot_desktop::MAX_ATTACHMENTS
            )));
            return;
        }
        s.conversation.clone()
    };
    let hash = item.id.clone();
    let fallback_name = item
        .filename
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| item.label());
    if !serabot_desktop::valid_attachment_name(&fallback_name) {
        error.set(Some(format!(
            "{fallback_name}: only image, PDF, DOCX, XLSX, PPTX, TXT, MD or CSV files can be attached to chat."
        )));
        return;
    }
    attaching.set(Some(hash.clone()));
    error.set(None);
    spawn(async move {
        let attach_hash = hash.clone();
        let attach_conv = conversation.clone();
        let attach_name = fallback_name.clone();
        let res = run_library_job(session, move |client| {
            let (server_name, bytes) = client
                .artifact_capped(&attach_hash, serabot_desktop::MAX_ATTACHMENT_BYTES as u64)?;
            let name = if serabot_desktop::valid_attachment_name(&server_name) {
                server_name
            } else {
                attach_name
            };
            client.upload_attachment(&attach_conv, &name, &bytes)
        })
        .await;
        attaching.set(None);
        match res {
            Ok(attached) => {
                let mut s = session.write();
                if s.conversation != conversation {
                    s.open_conversation(conversation);
                }
                if s.composer_files.len() < serabot_desktop::MAX_ATTACHMENTS
                    && !s.composer_files.iter().any(|f| f.id == attached.id)
                {
                    s.composer_files.push(attached);
                }
                s.attach_notice = None;
                s.open_section(serabot_desktop::session::Section::Chat);
                selected.set(None);
            }
            Err(msg) => {
                error.set(Some(format!("Could not attach to chat: {msg}")));
            }
        }
    });
}

/// The Library page: tabs, search, date/sort filters, upload, and the items.
#[component]
pub fn LibraryView(session: Signal<Session>) -> Element {
    let mut session = session;
    let mut items = use_signal(Vec::<lib::LibraryItem>::new);
    let mut onedrive = use_signal(|| Option::<LibraryOnedriveStatus>::None);
    let mut loading = use_signal(|| true);
    let mut uploading = use_signal(|| false);
    let attaching = use_signal(|| Option::<String>::None);
    let mut error = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut tab = use_signal(KindFilter::default);
    let mut date = use_signal(DateFilter::default);
    let mut sort = use_signal(SortOrder::default);
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| Option::<lib::LibraryItem>::None);
    let mut view_mode = use_signal(|| ViewMode::from_pref(&session.read().prefs.library_view_mode));
    let thumbs = use_signal(HashMap::<String, String>::new);
    let thumb_failed = use_signal(BTreeSet::<String>::new);
    let viewer = use_signal(|| Option::<ViewerState>::None);
    // 0.75.4: document collections — the filter chips and the per-item tags.
    let mut collections = use_signal(Vec::<DocCollection>::new);
    let mut item_collections = use_signal(ItemCollections::new);
    let mut collection_filter = use_signal(|| Option::<String>::None);

    let mut reload = move || {
        loading.set(true);
        error.set(None);
        spawn(async move {
            match run_library_job(session, |c| c.global_library()).await {
                Ok(status) => {
                    items.set(status.items);
                    onedrive.set(Some(status.onedrive));
                    loading.set(false);
                }
                Err(msg) => {
                    loading.set(false);
                    error.set(Some(msg));
                }
            }
        });
    };
    use_hook(reload);

    // 0.75.4: load the collections and the item→collections map once on mount.
    // A failure leaves them empty so the Library still renders without tags.
    use_hook(move || {
        spawn(async move {
            if let Ok((colls, map)) = fetch_item_collections(session).await {
                collections.set(colls);
                item_collections.set(map);
            }
        });
    });

    let upload = move |_| {
        let picked = pick_library_files();
        if picked.is_empty() {
            return;
        }
        uploading.set(true);
        notice.set(None);
        error.set(None);
        spawn(async move {
            let mut ok = 0usize;
            let mut failed: Vec<String> = Vec::new();
            for file in picked {
                match file {
                    Ok((name, bytes)) => {
                        let upload_name = name.clone();
                        match run_library_job(session, move |c| {
                            c.library_upload(&upload_name, &bytes)
                        })
                        .await
                        {
                            Ok(reply) => {
                                ok += 1;
                                if !reply.onedrive.is_empty()
                                    && reply.onedrive != "uploaded"
                                    && reply.onedrive != "off"
                                {
                                    failed.push(format!(
                                        "{name}: OneDrive mirror — {}",
                                        reply.onedrive
                                    ));
                                }
                            }
                            Err(msg) => failed.push(format!("{name}: {msg}")),
                        }
                    }
                    Err(msg) => failed.push(msg),
                }
            }
            uploading.set(false);
            let mut summary = format!("Uploaded {ok} file{}", if ok == 1 { "" } else { "s" });
            if !failed.is_empty() {
                summary.push_str(&format!(" ({} failed)", failed.len()));
                error.set(Some(failed.join("\n")));
            }
            notice.set(Some(summary));
            reload();
        });
    };

    let today = today_date();
    let shown: Vec<lib::LibraryItem> = {
        let base: Vec<lib::LibraryItem> =
            lib::view(&items.read(), tab(), date(), &query.read(), sort(), &today)
                .into_iter()
                .cloned()
                .collect();
        // 0.75.4: narrow to the picked collection, when one is active.
        match collection_filter() {
            None => base,
            Some(ref coll_id) => {
                let map = item_collections.read();
                base.into_iter()
                    .filter(|item| {
                        map.get(&item.id)
                            .is_some_and(|colls| colls.iter().any(|(id, _)| id == coll_id))
                    })
                    .collect()
            }
        }
    };
    let images: Vec<lib::LibraryItem> = shown
        .iter()
        .filter(|item| is_image(item))
        .cloned()
        .collect();
    // Only the first thumbnails are fetched automatically; the rest show
    // the type badge until the member narrows the filters.
    let thumb_ids: BTreeSet<String> = images
        .iter()
        .take(MAX_GRID_THUMBS)
        .map(|item| item.id.clone())
        .collect();
    let grouped = sort() != SortOrder::Name;
    let mut rows: Vec<(Option<String>, lib::LibraryItem)> = Vec::new();
    let mut last = String::new();
    for item in shown {
        let group = lib::date_group(item.day(), &today);
        let heading = (grouped && group != last).then(|| group.clone());
        last = group;
        rows.push((heading, item));
    }
    // Grid groups keep the same date headings, one grid per group.
    let mut grid_groups: Vec<(String, Vec<lib::LibraryItem>)> = Vec::new();
    for (heading, item) in &rows {
        let name = heading.clone().unwrap_or_else(|| {
            grid_groups
                .last()
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| "All files".to_owned())
        });
        if grid_groups
            .last()
            .is_none_or(|(last_name, _)| last_name != &name)
        {
            grid_groups.push((name, Vec::new()));
        }
        if let Some((_, group)) = grid_groups.last_mut() {
            group.push(item.clone());
        }
    }
    let downloading = session.read().downloading;
    let od = onedrive();
    let (mirror_label, mirror_tone, mirror_title) = match od.as_ref() {
        Some(o) if o.mirror && o.connected => (
            format!("OneDrive mirror: on ({})", o.folder),
            "pill onedrive-status ok",
            format!("Files here are automatically mirrored to OneDrive folder \"{}\".", o.folder),
        ),
        Some(o) if o.mirror => (
            "OneDrive mirror: not connected".to_owned(),
            "pill onedrive-status warn",
            "Mirroring is enabled, but your OneDrive account is not connected yet. Connect it under Integrations.".to_owned(),
        ),
        Some(_) => (
            "OneDrive mirror: off".to_owned(),
            "pill onedrive-status muted",
            "OneDrive mirroring is turned off on this server.".to_owned(),
        ),
        None => (
            "OneDrive mirror: checking\u{2026}".to_owned(),
            "pill onedrive-status muted",
            "Checking OneDrive mirror status.".to_owned(),
        ),
    };
    // 0.75.4: an owned snapshot of item id → collection names, so the cards and
    // rows can show their tags without holding a signal read across the rsx!.
    let coll_names: HashMap<String, Vec<String>> = item_collections
        .read()
        .iter()
        .map(|(id, colls)| {
            (
                id.clone(),
                colls.iter().map(|(_, name)| name.clone()).collect(),
            )
        })
        .collect();

    rsx! {
        div { class: "pane library-page",
            div { class: "pane-head",
                div {
                    h1 { class: "pane-title", "Library" }
                    p { class: "muted",
                        "Every file your bots made in any chat, plus files you upload here."
                    }
                }
                div { class: "pane-head-actions",
                    span { class: "{mirror_tone}", title: "{mirror_title}", "{mirror_label}" }
                    button {
                        class: "btn icon",
                        r#type: "button",
                        title: "Refresh",
                        "aria-label": "Refresh the library",
                        onclick: move |_| reload(),
                        Icon { name: "refresh", size: 14 }
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: uploading(),
                        onclick: upload,
                        Icon { name: "upload", size: 14 }
                        if uploading() { "Uploading\u{2026}" } else { "Upload" }
                    }
                }
            }
            div { class: "library-toolbar",
                div { class: "search-wrap",
                    input {
                        class: "input",
                        r#type: "search",
                        placeholder: "Search files\u{2026}",
                        "aria-label": "Search the library",
                        value: "{query}",
                        oninput: move |event| query.set(event.value()),
                    }
                }
                select {
                    class: "input library-sort",
                    "aria-label": "Sort files",
                    onchange: move |event| {
                        let value = event.value();
                        if let Some(order) = SortOrder::ALL.into_iter().find(|o| o.label() == value) {
                            sort.set(order);
                        }
                    },
                    for order in SortOrder::ALL {
                        option { key: "{order.label()}", value: "{order.label()}", selected: sort() == order, "{order.label()}" }
                    }
                }
                div { class: "seg library-view-toggle", role: "group", "aria-label": "View",
                    for mode in ViewMode::ALL {
                        button {
                            key: "{mode.label()}",
                            r#type: "button",
                            class: if view_mode() == mode { "seg-btn active" } else { "seg-btn" },
                            "aria-pressed": if view_mode() == mode { "true" } else { "false" },
                            onclick: move |_| {
                                view_mode.set(mode);
                                let mut next = session.read().prefs.clone();
                                if next.library_view_mode != mode.as_str() {
                                    next.library_view_mode = mode.as_str().to_owned();
                                    session.write().set_prefs(next);
                                }
                            },
                            "{mode.label()}"
                        }
                    }
                }
            }
            div { class: "seg", role: "tablist", "aria-label": "Library tabs",
                for option in KindFilter::ALL {
                    button {
                        key: "{option.label()}",
                        r#type: "button",
                        role: "tab",
                        class: if tab() == option { "seg-btn active" } else { "seg-btn" },
                        "aria-selected": if tab() == option { "true" } else { "false" },
                        onclick: move |_| tab.set(option),
                        "{option.label()}"
                    }
                }
            }
            div { class: "library-chips", role: "group", "aria-label": "Date",
                for option in DateFilter::ALL {
                    button {
                        key: "{option.label()}",
                        r#type: "button",
                        class: if date() == option { "chip-toggle on" } else { "chip-toggle" },
                        "aria-pressed": if date() == option { "true" } else { "false" },
                        onclick: move |_| date.set(option),
                        "{option.label()}"
                    }
                }
            }
            // 0.75.4: collection filter chips, above the grid. Only shown when
            // the member has collections; "All" clears the filter.
            if !collections().is_empty() {
                div { class: "library-chips library-collection-chips", role: "group", "aria-label": "Filter by collection",
                    button {
                        r#type: "button",
                        class: if collection_filter().is_none() { "chip-toggle on" } else { "chip-toggle" },
                        "aria-pressed": if collection_filter().is_none() { "true" } else { "false" },
                        onclick: move |_| collection_filter.set(None),
                        "All"
                    }
                    for coll in collections() {
                        // `coll` is owned (not Copy): clone the id into a
                        // separate binding for the `move` handler so the card
                        // text and attributes can still borrow `coll`.
                        let active = collection_filter().as_deref() == Some(coll.id.as_str());
                        let onclick_id = coll.id.clone();
                        button {
                            key: "{coll.id}",
                            r#type: "button",
                            class: if active { "chip-toggle on" } else { "chip-toggle" },
                            "aria-pressed": if active { "true" } else { "false" },
                            title: "{coll.description}",
                            onclick: move |_| collection_filter.set(Some(onclick_id.clone())),
                            "{coll.name}"
                        }
                    }
                }
            }
            if let Some(msg) = error() {
                div { class: "banner err", role: "alert", span { class: "grow", "{msg}" } }
            }
            if let Some(msg) = notice() {
                div { class: "banner info", role: "status", span { class: "grow", "{msg}" } }
            }
            if loading() && items().is_empty() {
                p { class: "hint", role: "status", "Loading the library\u{2026}" }
            } else if items().is_empty() {
                p { class: "hint",
                    "Nothing here yet. Files your bots made in any chat and files you upload will show up here."
                }
            } else if rows.is_empty() {
                p { class: "hint", "No files match these filters." }
            } else if view_mode() == ViewMode::Grid {
                div { class: "library-grid-wrap", role: "list",
                    for (group_name, group_items) in grid_groups {
                        div { key: "{group_name}", class: "library-grid-group",
                            div { class: "library-day", "{group_name}" }
                            div { class: "library-grid",
                                for item in group_items.iter() {
                                    LibraryCard {
                                        key: "{item.kind}-{item.id}",
                                        session,
                                        item: item.clone(),
                                        images: images.clone(),
                                        viewer,
                                        selected,
                                        thumbs,
                                        thumb_failed,
                                        downloading,
                                        fetch_thumb: thumb_ids.contains(&item.id)
                                            && item.size_bytes.is_none_or(|size| size <= MAX_THUMBNAIL_IMAGE_BYTES),
                                        attaching,
                                        error,
                                        collection_names: coll_names.get(&item.id).cloned().unwrap_or_default(),
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                div { class: "library-list", role: "list",
                    for (heading, item) in rows {
                        div { key: "{item.kind}-{item.id}", class: "library-item",
                        if let Some(heading) = heading {
                            div { class: "library-day", "{heading}" }
                        }
                        div { class: "library-row-wrap", role: "listitem",
                            button {
                                class: "library-row",
                                r#type: "button",
                                onclick: {
                                    let item = item.clone();
                                    move |_| selected.set(Some(item.clone()))
                                },
                                span { class: "library-ext", "{item.extension()}" }
                                span { class: "library-copy",
                                    span { class: "library-name", "{item.label()}" }
                                    span { class: "library-meta",
                                        if item.generated() { "Made by bots" } else { "Uploaded" }
                                        " \u{b7} {item.day()}"
                                    }
                                    // 0.75.4: collection tags.
                                    if let Some(names) = coll_names.get(&item.id)
                                        && !names.is_empty()
                                    {
                                        span { class: "library-tags",
                                            for name in names {
                                                span { key: "{name}", class: "collection-tag", "{name}" }
                                            }
                                        }
                                    }
                                }
                            }
                            button {
                                class: "btn ghost sm library-row-attach",
                                r#type: "button",
                                title: "Attach to active chat composer",
                                disabled: attaching().as_deref() == Some(item.id.as_str()),
                                onclick: {
                                    let item = item.clone();
                                    move |_| attach_item_to_chat(session, item.clone(), attaching, error, selected)
                                },
                                Icon { name: "paperclip", size: 13 }
                                if attaching().as_deref() == Some(item.id.as_str()) {
                                    "Attaching\u{2026}"
                                } else {
                                    "Attach to chat"
                                }
                            }
                        }
                        }
                    }
                }
            }
            if let Some(item) = selected() {
                LibraryItemDialog { session, item, downloading, selected, images: images.clone(), viewer, onedrive: od.clone(), attaching, error }
            }
            if viewer().is_some() {
                ImageViewer { session, viewer, downloading }
            }
        }
    }
}

/// One grid card: a real thumbnail for images, a type badge otherwise, plus
/// filename, size, date, bot/chat, and clear Open / Attach actions.
#[component]
fn LibraryCard(
    session: Signal<Session>,
    item: lib::LibraryItem,
    images: Vec<lib::LibraryItem>,
    viewer: Signal<Option<ViewerState>>,
    selected: Signal<Option<lib::LibraryItem>>,
    thumbs: Signal<HashMap<String, String>>,
    thumb_failed: Signal<BTreeSet<String>>,
    downloading: bool,
    fetch_thumb: bool,
    attaching: Signal<Option<String>>,
    error: Signal<Option<String>>,
    /// 0.75.4: the names of the collections this item belongs to.
    collection_names: Vec<String>,
) -> Element {
    let item_image = is_image(&item);
    let thumb_url = thumbs.read().get(&item.id).cloned();
    let size = lib::human_size(item.size_bytes);
    let ext = item.extension();
    let badge = if ext.is_empty() {
        "FILE".into()
    } else {
        ext.to_uppercase()
    };
    let origin = if item.generated() {
        "Made by bots"
    } else {
        "Uploaded"
    };
    let chat = item
        .conversation_title
        .clone()
        .filter(|title| !title.trim().is_empty());
    let open_id = item.id.clone();
    let attach_item = item.clone();
    let is_attaching = attaching().as_deref() == Some(item.id.as_str());
    let details_item = item.clone();
    let media_item = item.clone();
    let images_for_media = images.clone();
    rsx! {
        div { class: "library-card", role: "listitem",
            button {
                class: "library-card-media",
                r#type: "button",
                "aria-label": if item_image { format!("View {}", item.label()) } else { format!("Open {}", item.label()) },
                onclick: move |_| {
                    if is_image(&media_item) {
                        open_viewer(viewer, &images_for_media, &media_item);
                    } else {
                        selected.set(Some(media_item.clone()));
                    }
                },
                if item_image {
                    if let Some(url) = thumb_url {
                        img {
                            class: "library-card-thumb",
                            src: "{url}",
                            alt: "{item.label()}",
                            loading: "lazy",
                        }
                    } else {
                        LibraryThumb { session, hash: item.id.clone(), enabled: fetch_thumb, thumbs, thumb_failed }
                        span { class: "library-ext library-card-ext", "{badge}" }
                    }
                } else {
                    span { class: "library-ext library-card-ext", "{badge}" }
                }
            }
            div { class: "library-card-copy",
                span { class: "library-name library-card-name", title: "{item.label()}", "{item.label()}" }
                span { class: "library-meta",
                    "{origin} \u{b7} {item.day()}"
                    if let Some(size) = size { " \u{b7} {size}" }
                }
                if let Some(chat) = chat {
                    span { class: "library-meta", "{chat}" }
                } else {
                    span { class: "library-meta", "{humanize_label(&item.tool)}" }
                }
                // 0.75.4: collection tags.
                if !collection_names.is_empty() {
                    span { class: "library-tags",
                        for name in &collection_names {
                            span { key: "{name}", class: "collection-tag", "{name}" }
                        }
                    }
                }
            }
            div { class: "library-card-actions",
                button {
                    class: "btn primary sm",
                    r#type: "button",
                    title: "Open with the default app",
                    disabled: downloading,
                    onclick: move |_| session.write().open_artifact(open_id.clone()),
                    "Open"
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    title: "Attach to active chat composer",
                    disabled: is_attaching,
                    onclick: move |_| attach_item_to_chat(session, attach_item.clone(), attaching, error, selected),
                    Icon { name: "paperclip", size: 12 }
                    if is_attaching { "Attaching\u{2026}" } else { "Attach" }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: move |_| selected.set(Some(details_item.clone())),
                    "Details"
                }
            }
        }
    }
}

/// Fetches one grid thumbnail on mount (the card remounts when its item
/// changes, so a mount fetch is the right trigger). Failures are remembered
/// so a card never retries in a loop.
#[component]
fn LibraryThumb(
    session: Signal<Session>,
    hash: String,
    enabled: bool,
    thumbs: Signal<HashMap<String, String>>,
    thumb_failed: Signal<BTreeSet<String>>,
) -> Element {
    let hash_for_effect = hash.clone();
    use_effect(move || {
        if !enabled
            || thumbs.peek().contains_key(&hash_for_effect)
            || thumb_failed.peek().contains(&hash_for_effect)
        {
            return;
        }
        let hash = hash_for_effect.clone();
        spawn(async move {
            match fetch_thumb(session, hash.clone()).await {
                Some(url) => {
                    thumbs.write().insert(hash, url);
                }
                None => {
                    thumb_failed.write().insert(hash);
                }
            }
        });
    });
    rsx! {}
}

/// The full image viewer: large image, zoom, prev/next through the filtered
/// images, Download, Open with default app, and Go to chat.
#[component]
fn ImageViewer(
    session: Signal<Session>,
    viewer: Signal<Option<ViewerState>>,
    downloading: bool,
) -> Element {
    let mut viewer = viewer;
    // Hooks first: they must run on every render, before any early return.
    let mut image = use_signal(|| Option::<(String, String)>::None);
    use_effect(move || {
        let Some(current) = viewer
            .read()
            .as_ref()
            .and_then(|current| current.items.get(current.index).cloned())
        else {
            return;
        };
        if image
            .peek()
            .as_ref()
            .is_some_and(|(hash, _)| hash == &current.id)
        {
            return;
        }
        image.set(None);
        let hash = current.id.clone();
        spawn(async move {
            if let Some(url) = fetch_full_image(session, hash.clone()).await {
                let still_showing = viewer
                    .peek()
                    .as_ref()
                    .and_then(|current| current.items.get(current.index))
                    .is_some_and(|shown| shown.id == hash);
                if still_showing {
                    image.set(Some((hash, url)));
                }
            }
        });
    });
    let Some(state) = viewer.read().clone() else {
        return rsx! {};
    };
    let total = state.items.len();
    if total == 0 {
        return rsx! {};
    }
    let index = state.index.min(total - 1);
    let Some(item) = state.items.get(index).cloned() else {
        return rsx! {};
    };
    let zoom = state.zoom;

    let scale = zoom as f32 / 100.0;
    let style = format!("transform: scale({scale:.2});");
    let size = lib::human_size(item.size_bytes);
    let generated = item.generated();
    let conversation = item.conversation_id.clone();
    let download_id = item.id.clone();
    let open_id = item.id.clone();
    rsx! {
        div { class: "library-scrim library-viewer-scrim", onclick: move |_| viewer.set(None) }
        div {
            class: "library-viewer",
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "{item.label()}",
            tabindex: "0",
            onkeydown: move |event: KeyboardEvent| {
                match event.key() {
                    Key::Escape => {
                        event.prevent_default();
                        viewer.set(None);
                    }
                    Key::ArrowLeft => viewer_step(viewer, -1),
                    Key::ArrowRight => viewer_step(viewer, 1),
                    Key::Character(ref pressed) if pressed == "+" || pressed == "=" => {
                        viewer_zoom(viewer, 25);
                    }
                    Key::Character(ref pressed) if pressed == "-" => {
                        viewer_zoom(viewer, -25);
                    }
                    Key::Character(ref pressed) if pressed == "0" => {
                        viewer_zoom_reset(viewer);
                    }
                    _ => {}
                }
            },
            div { class: "library-viewer-head",
                div { class: "library-viewer-title",
                    h3 { "{item.label()}" }
                    span { class: "library-meta",
                        "Image {index + 1} / {total}"
                        if let Some(size) = size { " \u{b7} {size}" }
                        " \u{b7} {item.day()}"
                    }
                }
                button {
                    class: "btn icon",
                    r#type: "button",
                    "aria-label": "Close viewer",
                    onclick: move |_| viewer.set(None),
                    Icon { name: "x", size: 15 }
                }
            }
            div { class: "library-viewer-stage",
                if let Some((_, url)) = image() {
                    img {
                        class: "library-viewer-img",
                        src: "{url}",
                        alt: "{item.label()}",
                        style: "{style}",
                    }
                } else {
                    p { class: "hint", role: "status", "Loading the image\u{2026}" }
                }
            }
            div { class: "library-viewer-bar",
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: total <= 1,
                    onclick: move |_| viewer_step(viewer, -1),
                    Icon { name: "chevron-left", size: 14 }
                    "Previous"
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: total <= 1,
                    onclick: move |_| viewer_step(viewer, 1),
                    "Next"
                    Icon { name: "chevron-right", size: 14 }
                }
                span { class: "library-viewer-zoom",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        "aria-label": "Zoom out",
                        onclick: move |_| viewer_zoom(viewer, -25),
                        "\u{2212}"
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        title: "Reset zoom",
                        onclick: move |_| viewer_zoom_reset(viewer),
                        "{zoom}%"
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        "aria-label": "Zoom in",
                        onclick: move |_| viewer_zoom(viewer, 25),
                        "+"
                    }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: downloading,
                    onclick: move |_| session.write().download_artifact(download_id.clone()),
                    Icon { name: "download", size: 14 }
                    "Save to Downloads"
                }
                button {
                    class: "btn primary sm",
                    r#type: "button",
                    disabled: downloading,
                    onclick: move |_| session.write().open_artifact(open_id.clone()),
                    Icon { name: "external", size: 14 }
                    "Open with default app"
                }
                if generated {
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        onclick: move |_| {
                            viewer.set(None);
                            session.write().open_conversation(conversation.clone());
                        },
                        Icon { name: "chat", size: 14 }
                        "Go to chat"
                    }
                }
            }
        }
    }
}

/// View modes available in the Library viewer modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogViewMode {
    Pages,
    Document,
    Slides,
    Sheet,
    Pdf,
    Rendered,
    Table,
    Text,
    Raw,
}

impl DialogViewMode {
    fn label(self) -> &'static str {
        match self {
            Self::Pages => "Pages",
            Self::Document => "Document",
            Self::Slides => "Slides",
            Self::Sheet => "Sheet",
            Self::Pdf => "PDF",
            Self::Rendered => "Rendered",
            Self::Table => "Table",
            Self::Text => "Text",
            Self::Raw => "Raw",
        }
    }
}

/// Fetched preview payloads for one item in `LibraryItemDialog`.
#[derive(Clone, Debug, Default, PartialEq)]
struct DialogContent {
    pdf_bytes: Option<Vec<u8>>,
    artifact_preview: Option<ArtifactPreview>,
    doc_fallback: Option<LibraryDocPreview>,
    image_url: Option<String>,
}

/// Loading state for `LibraryItemDialog`.
#[derive(Clone, Debug, PartialEq)]
enum DialogLoadState {
    Idle,
    Loading,
    Ready(Box<DialogContent>),
    Unavailable(String),
}

fn is_previewable_item(item: &lib::LibraryItem) -> bool {
    is_image(item)
        || is_pdf(item)
        || matches!(
            item.extension().as_str(),
            "pptx" | "xlsx" | "xlsm" | "docx" | "md" | "markdown" | "txt" | "csv"
        )
}

fn truncate_preview_text(text: &str) -> String {
    let mut shown: String = text.chars().take(MAX_PREVIEW_TEXT_SHOWN).collect();
    if text.chars().count() > MAX_PREVIEW_TEXT_SHOWN {
        shown.push_str("\n\n[Preview truncated \u{2014} open the file for the full text]");
    }
    shown
}

/// Parse bounded CSV rows for table preview, handling quoted fields and `""` escapes.
fn parse_csv_rows(raw: &str, max_rows: usize, max_cols: usize) -> (Vec<Vec<String>>, bool) {
    let mut rows = Vec::new();
    let mut current_row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut truncated = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    if current_row.len() < max_cols {
                        current_row.push(std::mem::take(&mut field));
                    } else {
                        field.clear();
                        truncated = true;
                    }
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    if current_row.len() < max_cols {
                        current_row.push(std::mem::take(&mut field));
                    } else {
                        field.clear();
                        truncated = true;
                    }
                    if !current_row.iter().all(|c| c.is_empty()) || !rows.is_empty() {
                        rows.push(std::mem::take(&mut current_row));
                        if rows.len() >= max_rows {
                            truncated = chars.peek().is_some();
                            break;
                        }
                    } else {
                        current_row.clear();
                    }
                }
                '\n' => {
                    if current_row.len() < max_cols {
                        current_row.push(std::mem::take(&mut field));
                    } else {
                        field.clear();
                        truncated = true;
                    }
                    if !current_row.iter().all(|c| c.is_empty()) || !rows.is_empty() {
                        rows.push(std::mem::take(&mut current_row));
                        if rows.len() >= max_rows {
                            truncated = chars.peek().is_some();
                            break;
                        }
                    } else {
                        current_row.clear();
                    }
                }
                _ => field.push(ch),
            }
        }
    }
    if rows.len() < max_rows && (!field.is_empty() || !current_row.is_empty()) {
        if current_row.len() < max_cols {
            current_row.push(field);
        } else {
            truncated = true;
        }
        rows.push(current_row);
    }
    (rows, truncated)
}

fn available_view_modes(item: &lib::LibraryItem, content: &DialogContent) -> Vec<DialogViewMode> {
    let ext = item.extension();
    let has_pdf = content.pdf_bytes.is_some();
    let has_text = content
        .artifact_preview
        .as_ref()
        .and_then(|p| p.text.as_deref())
        .is_some_and(|t| !t.trim().is_empty());
    let visual = content.artifact_preview.as_ref().map(|p| &p.visual);

    if is_pdf(item) {
        let mut modes = Vec::new();
        if has_pdf || matches!(visual, Some(PreviewVisual::Pdf { .. })) {
            modes.push(DialogViewMode::Pages);
        }
        if has_text {
            modes.push(DialogViewMode::Text);
        }
        return modes;
    }

    match ext.as_str() {
        "docx" => {
            let mut modes = Vec::new();
            if has_pdf {
                modes.push(DialogViewMode::Pages);
            }
            if matches!(visual, Some(PreviewVisual::Docx { .. })) {
                modes.push(DialogViewMode::Document);
            }
            if has_text {
                modes.push(DialogViewMode::Text);
            }
            modes
        }
        "pptx" => {
            let mut modes = Vec::new();
            if has_pdf {
                modes.push(DialogViewMode::Pages);
            }
            let has_slides = matches!(visual, Some(PreviewVisual::Pptx { .. }))
                || content
                    .doc_fallback
                    .as_ref()
                    .is_some_and(|d| !d.slides.is_empty());
            if has_slides {
                modes.push(DialogViewMode::Slides);
            }
            if has_text {
                modes.push(DialogViewMode::Text);
            }
            modes
        }
        "xlsx" | "xlsm" => {
            let mut modes = Vec::new();
            let has_sheets = matches!(visual, Some(PreviewVisual::Xlsx { .. }))
                || content
                    .doc_fallback
                    .as_ref()
                    .is_some_and(|d| !d.sheets.is_empty());
            if has_sheets {
                modes.push(DialogViewMode::Sheet);
            }
            if has_pdf {
                modes.push(DialogViewMode::Pdf);
            }
            modes
        }
        "md" | "markdown" => vec![DialogViewMode::Rendered, DialogViewMode::Raw],
        "csv" => vec![DialogViewMode::Table, DialogViewMode::Raw],
        "txt" => vec![DialogViewMode::Text],
        _ => Vec::new(),
    }
}

/// Load the in-app preview payloads for one item:
/// - `artifact_preview_pdf` for PDF, DOCX, PPTX, XLSX/XLSM
/// - `artifact_preview` (with `library_preview_doc` fallback for PPTX/XLSX)
/// - full-size image for images
async fn load_dialog_content(session: Signal<Session>, item: lib::LibraryItem) -> DialogLoadState {
    if !valid_hash(&item.id) {
        return DialogLoadState::Unavailable(
            "No in-app preview for this file. Open it with its app instead.".into(),
        );
    }
    if is_image(&item) {
        return match fetch_full_image(session, item.id.clone()).await {
            Some(url) => DialogLoadState::Ready(Box::new(DialogContent {
                image_url: Some(url),
                ..Default::default()
            })),
            None => DialogLoadState::Unavailable(
                "Could not load an image preview. Open the file to view it.".into(),
            ),
        };
    }

    let ext = item.extension();
    if is_pdf(&item) || ext == "docx" {
        let h1 = item.id.clone();
        let h2 = item.id.clone();
        let pdf_res = run_library_job(session, move |c| c.artifact_preview_pdf(&h1)).await;
        let prev_res = run_library_job(session, move |c| c.artifact_preview(&h2)).await;
        let pdf_bytes = pdf_res.ok().flatten();
        let artifact_preview = prev_res.ok().flatten();
        if pdf_bytes.is_none() && artifact_preview.is_none() {
            return DialogLoadState::Unavailable(
                "No preview for this file yet. Open it to see the full file.".into(),
            );
        }
        return DialogLoadState::Ready(Box::new(DialogContent {
            pdf_bytes,
            artifact_preview,
            ..Default::default()
        }));
    }

    if matches!(ext.as_str(), "pptx" | "xlsx" | "xlsm") {
        let h1 = item.id.clone();
        let h2 = item.id.clone();
        let pdf_res = run_library_job(session, move |c| c.artifact_preview_pdf(&h1)).await;
        let prev_res = run_library_job(session, move |c| c.artifact_preview(&h2)).await;
        let pdf_bytes = pdf_res.ok().flatten();
        let artifact_preview = prev_res.ok().flatten();
        let has_native_visual = matches!(
            (ext.as_str(), artifact_preview.as_ref().map(|p| &p.visual)),
            ("pptx", Some(PreviewVisual::Pptx { .. }))
                | ("xlsx" | "xlsm", Some(PreviewVisual::Xlsx { .. }))
        );
        let doc_fallback = if !has_native_visual {
            let kind = if ext == "xlsm" {
                "xlsx".to_owned()
            } else {
                ext.clone()
            };
            let h3 = item.id.clone();
            run_library_job(session, move |c| c.library_preview_doc(&h3, &kind))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        if pdf_bytes.is_none() && artifact_preview.is_none() && doc_fallback.is_none() {
            return DialogLoadState::Unavailable(
                "No preview for this file yet. Open it to see the full file.".into(),
            );
        }
        return DialogLoadState::Ready(Box::new(DialogContent {
            pdf_bytes,
            artifact_preview,
            doc_fallback,
            ..Default::default()
        }));
    }

    if matches!(ext.as_str(), "md" | "markdown" | "txt" | "csv") {
        let hash = item.id.clone();
        return match run_library_job(session, move |c| c.artifact_preview(&hash)).await {
            Ok(Some(preview)) => DialogLoadState::Ready(Box::new(DialogContent {
                artifact_preview: Some(preview),
                ..Default::default()
            })),
            Ok(None) => DialogLoadState::Unavailable(
                "No preview for this file yet. Open it to see the full file.".into(),
            ),
            Err(msg) => DialogLoadState::Unavailable(format!("Preview failed: {msg}")),
        };
    }

    DialogLoadState::Unavailable(
        "No in-app preview for this file type. Open it with its app instead.".into(),
    )
}

/// One library item: full-height visual preview modal for previewable files and
/// PDFs, or compact metadata dialog for other files, with a pinned action bar.
#[component]
fn LibraryItemDialog(
    session: Signal<Session>,
    item: lib::LibraryItem,
    downloading: bool,
    selected: Signal<Option<lib::LibraryItem>>,
    images: Vec<lib::LibraryItem>,
    viewer: Signal<Option<ViewerState>>,
    onedrive: Option<LibraryOnedriveStatus>,
    attaching: Signal<Option<String>>,
    error: Signal<Option<String>>,
) -> Element {
    let mut session = session;
    let mut selected = selected;
    let size = lib::human_size(item.size_bytes);
    let source = if item.generated() {
        format!("Made by bots ({})", humanize_label(&item.tool))
    } else {
        "Uploaded by you".to_owned()
    };
    let chat = item
        .conversation_title
        .clone()
        .filter(|title| !title.trim().is_empty());
    let generated = item.generated();
    let id = item.id.clone();
    let conversation = item.conversation_id.clone();
    let mirror_status = match onedrive.as_ref() {
        Some(o) if o.mirror && o.connected => format!("OneDrive ({})", o.folder),
        Some(o) if o.mirror => "OneDrive not connected".to_owned(),
        Some(_) => "OneDrive off".to_owned(),
        None => "Checking OneDrive\u{2026}".to_owned(),
    };
    let is_attaching = attaching().as_deref() == Some(id.as_str());
    let attach_item = item.clone();
    let previewable = is_previewable_item(&item);

    let mut load_state = use_signal(|| DialogLoadState::Idle);
    let mut loaded_id = use_signal(String::new);
    let mut view_mode = use_signal(|| Option::<DialogViewMode>::None);
    let mut sheet_idx = use_signal(|| 0usize);
    let mut slide_idx = use_signal(|| 0usize);
    let mut slide_zoom = use_signal(|| 100u32);

    use_effect(move || {
        let Some(current) = selected.read().clone() else {
            return;
        };
        if loaded_id.peek().as_str() == current.id.as_str()
            && !matches!(&*load_state.peek(), DialogLoadState::Idle)
        {
            return;
        }
        loaded_id.set(current.id.clone());
        view_mode.set(None);
        sheet_idx.set(0);
        slide_idx.set(0);
        slide_zoom.set(100);
        if !is_previewable_item(&current) {
            load_state.set(DialogLoadState::Idle);
            return;
        }
        load_state.set(DialogLoadState::Loading);
        let req_id = current.id.clone();
        spawn(async move {
            let next = load_dialog_content(session, current).await;
            if selected.peek().as_ref().is_some_and(|cur| cur.id == req_id) {
                load_state.set(next);
            }
        });
    });

    let current_state = load_state();
    let modes = match &current_state {
        DialogLoadState::Ready(content) => available_view_modes(&item, content),
        _ => Vec::new(),
    };
    let active_mode = view_mode()
        .filter(|m| modes.contains(m))
        .or_else(|| modes.first().copied());

    let filename = item.filename.clone().unwrap_or_else(|| item.label());
    let ext_icon = file_icon_src(&filename);
    let view_item = item.clone();
    let images_for_view = images.clone();

    let viewer_body = match current_state {
        DialogLoadState::Idle => rsx! {},
        DialogLoadState::Loading => rsx! {
            div { class: "preview-dock-empty", role: "status",
                span { class: "spinner", "aria-hidden": "true" }
                span { "Loading preview\u{2026}" }
            }
        },
        DialogLoadState::Unavailable(message) => rsx! {
            div { class: "preview-dock-empty",
                p { class: "hint", "{message}" }
            }
        },
        DialogLoadState::Ready(content) => {
            if let Some(url) = content.image_url {
                rsx! {
                    div { class: "library-preview-scroll library-image-scroll",
                        img {
                            class: "library-dialog-image-large",
                            src: "{url}",
                            alt: "{item.label()}",
                        }
                    }
                }
            } else {
                match active_mode {
                    Some(DialogViewMode::Pages) | Some(DialogViewMode::Pdf) => {
                        if let Some(bytes) = content.pdf_bytes {
                            rsx! {
                                NativePdfViewer {
                                    hash: item.id.clone(),
                                    pdf_bytes: bytes,
                                    title: item.label().to_owned(),
                                }
                            }
                        } else if let Some(preview) = content.artifact_preview.as_ref() {
                            match &preview.visual {
                                PreviewVisual::Pdf { pages, .. } => rsx! {
                                    div { class: "library-preview-scroll",
                                        div { class: "preview-doc-sheet",
                                            for p in pages.iter() {
                                                div { key: "pdf-txt-{p.page}", class: "preview-pdf-text-page",
                                                    div { class: "preview-pdf-page-badge", "Page {p.page}" }
                                                    for (pi, para) in p.text.split("\n\n").filter(|s| !s.trim().is_empty()).enumerate() {
                                                        p { key: "para-{pi}", class: "preview-doc-p", "{para.trim()}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                },
                                _ => rsx! {
                                    div { class: "preview-dock-empty",
                                        p { class: "hint", "PDF preview unavailable. Open the file to view it." }
                                    }
                                },
                            }
                        } else {
                            rsx! {
                                div { class: "preview-dock-empty",
                                    p { class: "hint", "PDF preview unavailable. Open the file to view it." }
                                }
                            }
                        }
                    }
                    Some(DialogViewMode::Document) => {
                        if let Some(preview) = content.artifact_preview.as_ref()
                            && let PreviewVisual::Docx { blocks } = &preview.visual
                        {
                            rsx! {
                                div { class: "library-preview-scroll",
                                    RichDocxView {
                                        blocks: blocks.clone(),
                                        truncated: preview.truncated,
                                    }
                                }
                            }
                        } else {
                            let raw = content
                                .artifact_preview
                                .as_ref()
                                .and_then(|p| p.text.as_deref())
                                .map(truncate_preview_text)
                                .unwrap_or_else(|| "No document preview available.".into());
                            rsx! {
                                div { class: "library-preview-scroll",
                                    div { class: "preview-doc-sheet",
                                        pre { class: "preview-raw-text", "{raw}" }
                                    }
                                }
                            }
                        }
                    }
                    Some(DialogViewMode::Slides) => {
                        let (slide_count, slides) = if let Some(preview) =
                            content.artifact_preview.as_ref()
                            && let PreviewVisual::Pptx {
                                slide_count,
                                slides,
                            } = &preview.visual
                        {
                            (*slide_count, slides.clone())
                        } else if let Some(doc) = content.doc_fallback.as_ref() {
                            let slides: Vec<SlideVisual> = doc
                                .slides
                                .iter()
                                .map(|s| SlideVisual {
                                    slide: s.index,
                                    title: s.title.clone(),
                                    text: s.text.clone(),
                                    width_pt: 720.0,
                                    height_pt: 405.0,
                                    background_hex: None,
                                    shapes: Vec::new(),
                                })
                                .collect();
                            (doc.slide_count.unwrap_or(slides.len()), slides)
                        } else {
                            (0, Vec::new())
                        };
                        rsx! {
                            RichPptxView {
                                slide_count,
                                slides,
                                active_page: slide_idx(),
                                zoom: slide_zoom(),
                                on_select_slide: move |idx| slide_idx.set(idx),
                                on_zoom: move |z| slide_zoom.set(z),
                            }
                        }
                    }
                    Some(DialogViewMode::Sheet) => {
                        let sheets = if let Some(preview) = content.artifact_preview.as_ref()
                            && let PreviewVisual::Xlsx { sheets } = &preview.visual
                        {
                            sheets.clone()
                        } else if let Some(doc) = content.doc_fallback.as_ref() {
                            doc.sheets
                                .iter()
                                .map(|s| SheetVisual {
                                    name: s.name.clone(),
                                    range: String::new(),
                                    rows: s.rows.clone(),
                                    truncated: doc.truncated,
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        rsx! {
                            RichXlsxView {
                                sheets,
                                active_page: sheet_idx(),
                                on_select_sheet: move |idx| sheet_idx.set(idx),
                            }
                        }
                    }
                    Some(DialogViewMode::Rendered) => {
                        let md = content
                            .artifact_preview
                            .as_ref()
                            .and_then(|p| match &p.visual {
                                PreviewVisual::Markdown { markdown } => Some(markdown.clone()),
                                _ => p.text.clone(),
                            })
                            .unwrap_or_default();
                        rsx! {
                            div { class: "library-preview-scroll",
                                div { class: "preview-doc-sheet preview-md-sheet",
                                    crate::ui::MarkdownBody {
                                        message_id: format!("lib-md-{}", item.id),
                                        content: md,
                                    }
                                }
                            }
                        }
                    }
                    Some(DialogViewMode::Table) => {
                        let raw = content
                            .artifact_preview
                            .as_ref()
                            .and_then(|p| p.text.as_deref())
                            .unwrap_or_default();
                        let (rows, truncated) =
                            parse_csv_rows(raw, MAX_CSV_ROWS_SHOWN, MAX_CSV_COLS_SHOWN);
                        let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
                        rsx! {
                            div { class: "library-preview-scroll",
                                if rows.is_empty() {
                                    div { class: "preview-dock-empty",
                                        p { class: "hint", "This CSV file has no rows to display." }
                                    }
                                } else {
                                    div { class: "xlsx-grid-wrap",
                                        table { class: "xlsx-grid library-csv-table",
                                            tbody {
                                                for (ri, row) in rows.iter().enumerate() {
                                                    tr {
                                                        key: "csv-r-{ri}",
                                                        class: if ri == 0 { "xlsx-header-row" } else { "" },
                                                        th { class: "xlsx-row-head", "{ri + 1}" }
                                                        for ci in 0..col_count {
                                                            {
                                                                let val = row.get(ci).map(String::as_str).unwrap_or("");
                                                                rsx! {
                                                                    td { key: "csv-c-{ci}", class: "xlsx-cell", "{val}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if truncated {
                                        p { class: "preview-truncated-note",
                                            "Showing first rows/columns. Open the file for the full table."
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(DialogViewMode::Text) | Some(DialogViewMode::Raw) | None => {
                        let raw = content
                            .artifact_preview
                            .as_ref()
                            .and_then(|p| match &p.visual {
                                PreviewVisual::Markdown { markdown }
                                    if active_mode == Some(DialogViewMode::Raw) =>
                                {
                                    Some(truncate_preview_text(markdown))
                                }
                                _ => p.text.as_deref().map(truncate_preview_text),
                            })
                            .or_else(|| {
                                content
                                    .artifact_preview
                                    .as_ref()
                                    .and_then(|p| p.render())
                                    .and_then(|c| match c {
                                        PreviewContent::Text(t) => Some(truncate_preview_text(&t)),
                                        _ => None,
                                    })
                            })
                            .unwrap_or_else(|| "No extracted text available.".into());
                        rsx! {
                            div { class: "library-preview-scroll",
                                div { class: "preview-doc-sheet",
                                    pre { class: "preview-raw-text", "{raw}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    rsx! {
        div { class: "library-scrim", onclick: move |_| selected.set(None) }
        div {
            class: if previewable { "library-dialog viewer-modal" } else { "library-dialog" },
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "{item.label()}",
            tabindex: "0",
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    selected.set(None);
                }
            },
            div { class: "library-dialog-head",
                div { class: "library-dialog-title-row",
                    span { class: "library-dialog-icon",
                        if let Some(src) = ext_icon {
                            img { class: "file-ext-icon", src: "{src}", alt: "" }
                        } else {
                            Icon {
                                name: if is_image(&item) { "image" } else { "paperclip" },
                                size: 18,
                            }
                        }
                    }
                    div { class: "library-dialog-title-copy",
                        h3 { "{item.label()}" }
                        div { class: "library-meta-strip",
                            span { "{stamp(&item.created_at)}" }
                            if let Some(size) = size.clone() {
                                span { "\u{b7} {size}" }
                            }
                            span { "\u{b7} {source}" }
                            if let Some(chat_title) = chat.clone() {
                                span { "\u{b7} {chat_title}" }
                            }
                            span { "\u{b7} {mirror_status}" }
                        }
                    }
                }
                div { class: "library-dialog-head-right",
                    if modes.len() > 1 {
                        div { class: "seg library-view-pills", role: "tablist", "aria-label": "Preview mode",
                            for mode in modes {
                                button {
                                    key: "{mode.label()}",
                                    r#type: "button",
                                    role: "tab",
                                    class: if active_mode == Some(mode) { "seg-btn active" } else { "seg-btn" },
                                    "aria-selected": if active_mode == Some(mode) { "true" } else { "false" },
                                    onclick: move |_| view_mode.set(Some(mode)),
                                    "{mode.label()}"
                                }
                            }
                        }
                    }
                    button {
                        class: "btn icon",
                        r#type: "button",
                        "aria-label": "Close",
                        onclick: move |_| selected.set(None),
                        Icon { name: "x", size: 15 }
                    }
                }
            }
            if previewable {
                div { class: "library-viewer-body",
                    {viewer_body}
                }
            } else {
                dl { class: "library-facts",
                    dt { "Date" }
                    dd { "{stamp(&item.created_at)}" }
                    dt { "Source" }
                    dd { "{source}" }
                    if let Some(chat) = chat.clone() {
                        dt { "Chat" }
                        dd { "{chat}" }
                    }
                    if let Some(name) = item.filename.clone() {
                        dt { "File" }
                        dd { "{name}" }
                    }
                    if let Some(size) = size {
                        dt { "Size" }
                        dd { "{size}" }
                    }
                    dt { "OneDrive" }
                    dd { "{mirror_status}" }
                }
            }
            div { class: "library-actions",
                button {
                    class: "btn primary sm",
                    r#type: "button",
                    disabled: is_attaching,
                    onclick: move |_| attach_item_to_chat(session, attach_item.clone(), attaching, error, selected),
                    Icon { name: "paperclip", size: 14 }
                    if is_attaching { "Attaching\u{2026}" } else { "Attach to chat" }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: downloading,
                    onclick: {
                        let id = id.clone();
                        move |_| session.write().open_artifact(id.clone())
                    },
                    Icon { name: "external", size: 14 }
                    "Open with default app"
                }
                if is_image(&item) {
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        onclick: move |_| open_viewer(viewer, &images_for_view, &view_item),
                        Icon { name: "external", size: 14 }
                        "View full size"
                    }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: downloading,
                    onclick: {
                        let id = id.clone();
                        move |_| session.write().reveal_artifact(id.clone())
                    },
                    Icon { name: "folder", size: 14 }
                    "Show in Explorer"
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    disabled: downloading,
                    onclick: {
                        let id = id.clone();
                        move |_| session.write().download_artifact(id.clone())
                    },
                    Icon { name: "download", size: 14 }
                    "Save to Downloads"
                }
                if generated {
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        onclick: move |_| {
                            selected.set(None);
                            session.write().open_conversation(conversation.clone());
                        },
                        Icon { name: "chat", size: 14 }
                        "Go to chat"
                    }
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: {
                        let hash = id.clone();
                        move |_| {
                            let conv = session.read().conversation.clone();
                            let hash = hash.clone();
                            spawn(async move {
                                let res = run_library_job(session, move |c| c.attach_library_item(&hash, &conv)).await;
                                if let Err(e) = res {
                                    error.set(Some(e));
                                } else {
                                    selected.set(None);
                                    session.write().open_section(serabot_desktop::session::Section::Chat);
                                }
                            });
                        }
                    },
                    Icon { name: "paperclip", size: 14 }
                    "Attach to chat"
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: {
                        let hash = id.clone();
                        move |_| {
                            let hash = hash.clone();
                            spawn(async move {
                                match run_library_job(session, move |c| c.index_library_item(&hash)).await {
                                    Ok(()) => session.write().push_toast(
                                        serabot_desktop::session::ToastTone::Ok,
                                        "Indexed for document search.",
                                    ),
                                    Err(e) => error.set(Some(e)),
                                }
                            });
                        }
                    },
                    Icon { name: "search", size: 14 }
                    "Index for RAG"
                }
                button {
                    class: "btn ghost sm danger",
                    r#type: "button",
                    onclick: {
                        let hash = id.clone();
                        move |_| {
                            let hash = hash.clone();
                            spawn(async move {
                                match run_library_job(session, move |c| c.delete_library_item(&hash)).await {
                                    Ok(()) => {
                                        selected.set(None);
                                        session.write().push_toast(
                                            serabot_desktop::session::ToastTone::Ok,
                                            "Deleted from Library.",
                                        );
                                    }
                                    Err(e) => error.set(Some(e)),
                                }
                            });
                        }
                    },
                    Icon { name: "trash", size: 14 }
                    "Delete"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ViewMode, parse_csv_rows};

    #[test]
    fn view_mode_pref_round_trip() {
        assert_eq!(ViewMode::from_pref("grid"), ViewMode::Grid);
        assert_eq!(ViewMode::from_pref("GRID"), ViewMode::Grid);
        assert_eq!(ViewMode::from_pref("list"), ViewMode::List);
        assert_eq!(ViewMode::from_pref("unknown"), ViewMode::List);
        assert_eq!(ViewMode::Grid.as_str(), "grid");
        assert_eq!(ViewMode::List.as_str(), "list");
    }

    #[test]
    fn parse_csv_handles_quotes_and_limits() {
        let csv = "name,note,amount\n\"Alice, B.\",\"He said \"\"hi\"\"\",42\nBob,ok,7\n";
        let (rows, truncated) = parse_csv_rows(csv, 10, 10);
        assert!(!truncated);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], vec!["name", "note", "amount"]);
        assert_eq!(rows[1], vec!["Alice, B.", "He said \"hi\"", "42"]);
        assert_eq!(rows[2], vec!["Bob", "ok", "7"]);

        let (capped, was_truncated) = parse_csv_rows(csv, 2, 2);
        assert!(was_truncated);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].len(), 2);
    }
}
