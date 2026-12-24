//! What the Library reads and writes.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use rune::{FileDialogOptions, Tx};
use serabot_desktop::bot_library::LibraryItem;
use serabot_desktop::session::{Section, ToastTone};
use serabot_desktop::{ApiClient, LibraryOnedriveStatus};

use super::{Collection, State, Thumb, jobs, jobs_of};
use crate::app::App;

/// Files one upload takes.
const MAX_PICKED: usize = 8;
/// Thumbnails fetched at once, and in total per visit.
const THUMBS_AT_ONCE: usize = 4;
pub const MAX_THUMBS: usize = 48;
pub const MAX_THUMB_SOURCE: u64 = 25 * 1024 * 1024;

/// Files still to send.
pub struct Upload {
    pub queue: VecDeque<PathBuf>,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    pub current: String,
    pub notes: Vec<String>,
}

struct Loaded {
    items: Vec<LibraryItem>,
    onedrive: LibraryOnedriveStatus,
    collections: Vec<Collection>,
    tags: HashMap<String, Vec<String>>,
}

fn fetch(client: &ApiClient) -> Result<Loaded, String> {
    let status = client.global_library().map_err(|e| e.to_string())?;
    // Collections only add chips: without them the files still show.
    let collections = client.list_collections().unwrap_or_default();
    let mut tags: HashMap<String, Vec<String>> = HashMap::new();
    if !collections.is_empty() {
        let documents = client.list_indexed_documents().unwrap_or_default();
        for collection in &collections {
            let members = client
                .list_collection_documents(&collection.id)
                .unwrap_or_default();
            for item in &status.items {
                let inside = members.iter().any(|member| {
                    member.document_id == item.id
                        || documents
                            .iter()
                            .any(|d| d.id == member.document_id && d.sha256 == item.id)
                });
                if inside {
                    tags.entry(item.id.clone())
                        .or_default()
                        .push(collection.id.clone());
                }
            }
        }
    }
    Ok(Loaded {
        items: status.items,
        onedrive: status.onedrive,
        collections: collections
            .into_iter()
            .map(|c| Collection {
                id: c.id,
                name: c.name,
                description: c.description,
            })
            .collect(),
        tags,
    })
}

pub fn load(app: &mut App, tx: &mut Tx) {
    if app.ui.library.loading {
        return;
    }
    app.ui.library.loading = true;
    app.ui.library.load_error = None;
    jobs::call(app, tx, jobs_of, fetch, |app, result, _| {
        let state = &mut app.ui.library;
        state.loading = false;
        match result {
            Ok(loaded) => apply(state, loaded),
            Err(error) => {
                state.load_error = Some(format!("Could not load the library. {error}"));
            }
        }
    });
}

fn apply(state: &mut State, loaded: Loaded) {
    state.loaded = true;
    state.items = loaded.items;
    state.onedrive = Some(loaded.onedrive);
    state.collections = loaded.collections;
    state.tags = loaded.tags;
    if let Some(wanted) = &state.collection
        && !state.collections.iter().any(|c| &c.id == wanted)
    {
        state.collection = None;
    }
}

pub fn pick_uploads(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Upload to Library".to_owned(),
        ..FileDialogOptions::default()
    };
    tx.open_files(options, |app: &mut App, result, tx: &mut Tx| match result {
        Ok(Some(paths)) => start_upload(app, tx, paths),
        Ok(None) => {}
        Err(error) => {
            app.ui.library.error = Some(format!("Could not open the file picker. {error}"));
        }
    });
}

pub fn start_upload(app: &mut App, tx: &mut Tx, paths: Vec<PathBuf>) {
    if app.ui.library.upload.is_some() || paths.is_empty() {
        return;
    }
    let skipped = paths.len().saturating_sub(MAX_PICKED);
    let queue: VecDeque<_> = paths.into_iter().take(MAX_PICKED).collect();
    let mut notes = Vec::new();
    if skipped > 0 {
        notes.push(format!(
            "Only {MAX_PICKED} files upload at once. {skipped} were left out."
        ));
    }
    app.ui.library.notice = None;
    app.ui.library.error = None;
    app.ui.library.upload = Some(Upload {
        total: queue.len(),
        queue,
        done: 0,
        failed: 0,
        current: String::new(),
        notes,
    });
    next_upload(app, tx);
}

/// The name a file would be stored under, or why it cannot be.
pub fn upload_name(path: &std::path::Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    if name.is_empty()
        || name.len() > 255
        || name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(format!("{name}: this file name cannot be used."));
    }
    Ok(name)
}

fn next_upload(app: &mut App, tx: &mut Tx) {
    let Some(upload) = app.ui.library.upload.as_mut() else {
        return;
    };
    let Some(path) = upload.queue.pop_front() else {
        finish_upload(app, tx);
        return;
    };
    let name = upload_name(&path);
    upload.current = name.clone().unwrap_or_default();
    jobs::call(
        app,
        tx,
        jobs_of,
        move |client| {
            let name = name?;
            let limit = serabot_desktop::MAX_LIBRARY_FILE_BYTES as u64;
            let meta = std::fs::metadata(&path)
                .map_err(|e| format!("{name}: could not read the file. {e}"))?;
            if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
                return Err(format!(
                    "{name}: library files must be between 1 byte and 100 MB."
                ));
            }
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("{name}: could not read the file. {e}"))?;
            let reply = client
                .library_upload(&name, &bytes)
                .map_err(|e| format!("{name}: {e}"))?;
            Ok((name, reply.onedrive))
        },
        |app, result, tx| {
            let Some(upload) = app.ui.library.upload.as_mut() else {
                return;
            };
            match result {
                Ok((name, mirror)) => {
                    upload.done += 1;
                    if !matches!(mirror.as_str(), "" | "uploaded" | "off") {
                        upload
                            .notes
                            .push(format!("{name}: OneDrive mirror: {mirror}"));
                    }
                }
                Err(error) => {
                    upload.failed += 1;
                    upload.notes.push(error);
                }
            }
            next_upload(app, tx);
        },
    );
}

fn finish_upload(app: &mut App, tx: &mut Tx) {
    let Some(upload) = app.ui.library.upload.take() else {
        return;
    };
    let plural = if upload.done == 1 { "file" } else { "files" };
    let mut notice = format!("Uploaded {} {plural}", upload.done);
    if upload.failed > 0 {
        notice.push_str(&format!(" ({} failed)", upload.failed));
    }
    notice.push('.');
    app.ui.library.notice = Some(notice);
    if !upload.notes.is_empty() {
        app.ui.library.error = Some(upload.notes.join("\n"));
    }
    if upload.done > 0 {
        load(app, tx);
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Sends one Library file to the composer of the open chat.
pub fn attach(app: &mut App, tx: &mut Tx, id: &str) {
    if app.ui.library.attaching {
        return;
    }
    let Some(item) = app.ui.library.items.iter().find(|i| i.id == id).cloned() else {
        return;
    };
    let label = item.label();
    let name = item.filename.clone().unwrap_or_else(|| label.clone());
    let problem = if !valid_hash(&item.id) {
        Some("This file has no artifact hash to attach.".to_owned())
    } else if app.session.composer_files.len() >= serabot_desktop::MAX_ATTACHMENTS {
        Some(format!(
            "The active chat already holds {} files. Remove one first.",
            serabot_desktop::MAX_ATTACHMENTS
        ))
    } else if !serabot_desktop::valid_attachment_name(&name) {
        Some(format!(
            "{label}: only image, PDF, DOCX, XLSX, PPTX, TXT, MD or CSV files can be attached to chat."
        ))
    } else {
        None
    };
    if let Some(problem) = problem {
        app.session.push_toast(ToastTone::Warn, problem);
        return;
    }
    app.ui.library.attaching = true;
    let conversation = app.session.conversation.clone();
    let target = conversation.clone();
    let hash = item.id.clone();
    jobs::call(
        app,
        tx,
        jobs_of,
        move |client| {
            let (_, bytes) = client
                .artifact_capped(&hash, serabot_desktop::MAX_ATTACHMENT_BYTES as u64)
                .map_err(|e| e.to_string())?;
            client
                .upload_attachment(&target, &name, &bytes)
                .map_err(|e| e.to_string())
        },
        move |app, result, _| {
            app.ui.library.attaching = false;
            match result {
                Ok(info) => {
                    if app.session.conversation != conversation {
                        app.session.open_conversation(conversation);
                    }
                    let files = &mut app.session.composer_files;
                    if files.len() < serabot_desktop::MAX_ATTACHMENTS
                        && !files.iter().any(|f| f.id == info.id)
                    {
                        files.push(info);
                    }
                    app.session.attach_notice = None;
                    app.ui.library.detail = None;
                    app.ui.library.viewer = None;
                    app.session.open_section(Section::Chat);
                }
                Err(error) => app.session.push_toast(
                    ToastTone::Error,
                    format!("Could not attach to chat: {error}"),
                ),
            }
        },
    );
}

pub fn index(app: &mut App, tx: &mut Tx, id: String) {
    jobs::call(
        app,
        tx,
        jobs_of,
        move |client| client.index_library_item(&id).map_err(|e| e.to_string()),
        |app, result, tx| match result {
            Ok(_) => {
                app.session
                    .push_toast(ToastTone::Ok, "Indexed for document search.");
                load(app, tx);
            }
            Err(error) => app.session.push_toast(
                ToastTone::Error,
                format!("Could not index the file. {error}"),
            ),
        },
    );
}

pub fn delete(app: &mut App, tx: &mut Tx) {
    let Some(confirm) = app.ui.library.confirm.as_ref() else {
        return;
    };
    if app.ui.library.deleting {
        return;
    }
    let id = confirm.id.clone();
    let gone = id.clone();
    app.ui.library.deleting = true;
    jobs::call(
        app,
        tx,
        jobs_of,
        move |client| client.delete_library_item(&id).map_err(|e| e.to_string()),
        move |app, result, tx| {
            app.ui.library.deleting = false;
            match result {
                Ok(_) => {
                    let state = &mut app.ui.library;
                    state.confirm = None;
                    state.detail = None;
                    state.viewer = None;
                    state.items.retain(|i| i.id != gone);
                    app.session
                        .push_toast(ToastTone::Ok, "Deleted from Library.");
                    load(app, tx);
                }
                Err(error) => {
                    if let Some(confirm) = app.ui.library.confirm.as_mut() {
                        confirm.error = Some(format!("Could not delete the file. {error}"));
                    }
                }
            }
        },
    );
}

/// A card came on screen and wants its picture.
pub fn want_thumb(app: &mut App, tx: &mut Tx, id: &str) {
    let state = &mut app.ui.library;
    if state.thumbs.contains_key(id) || state.thumbs.len() >= MAX_THUMBS || !valid_hash(id) {
        return;
    }
    state.thumbs.insert(id.to_owned(), Thumb::Loading);
    state.thumb_queue.push_back(id.to_owned());
    feed_thumbs(app, tx);
}

fn feed_thumbs(app: &mut App, tx: &mut Tx) {
    while app.ui.library.thumbs_in_flight.len() < THUMBS_AT_ONCE {
        let Some(hash) = app.ui.library.thumb_queue.pop_front() else {
            return;
        };
        app.ui.library.thumbs_in_flight.insert(hash.clone());
        let id = hash.clone();
        jobs::call(
            app,
            tx,
            jobs_of,
            move |client| {
                let small = client.library_thumbnail(&hash, 320).ok().flatten();
                let bytes = match small {
                    Some((mime, bytes)) if mime.starts_with("image/") => Some(bytes),
                    _ => super::preview::image_bytes(client, &hash),
                };
                bytes
                    .and_then(|bytes| super::preview::decode(bytes, [480.0, 320.0]))
                    .ok_or_else(|| "no picture".to_owned())
            },
            move |app, result, tx| {
                let state = &mut app.ui.library;
                state.thumbs_in_flight.remove(&id);
                let thumb = result.map_or(Thumb::Failed, Thumb::Ready);
                state.thumbs.insert(id, thumb);
                feed_thumbs(app, tx);
            },
        );
    }
}

/// Shared empty cache used to decode off the UI thread.
pub fn waker() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| {})
}
