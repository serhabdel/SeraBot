//! Reply markdown: code blocks with a copy button, https links only, citation chips
//! and the source they open. Reply text is untrusted: images are never fetched, and a
//! link opens only when `chat_links::safe_chat_link` accepts it.

use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use rune::{Cx, El, PillStyle, Tx, col, row};
use rune_kit::markdown::{Case, CodeFrame, Dialect, MissingImage, TextLink};
use rune_kit::{Button, ButtonVariant, Callout, Dialog, Kit, Markdown, Skeleton};
use secrecy::SecretString;
use serabot_desktop::chat_links::safe_chat_link;
use serabot_desktop::{ApiClient, DocumentChunk};

use super::helpers::{self, COPIED_MS, line, para};
use super::{room, room_mut};
use crate::app::{App, icons};

const CITE: &str = "serabot-cite:";

/// Where a citation points, and what came back for it.
pub struct Citation {
    doc_id: String,
    chunk_idx: i64,
    /// Filled by the thread that asks the server.
    answer: Arc<Mutex<Option<Result<DocumentChunk, String>>>>,
}

impl Citation {
    pub fn answered(doc_id: &str, chunk_idx: i64, answer: Result<DocumentChunk, String>) -> Self {
        Self {
            doc_id: doc_id.to_owned(),
            chunk_idx,
            answer: Arc::new(Mutex::new(Some(answer))),
        }
    }
}

/// `doc:chunk` of a `[cite:…]` handle. The id may hold colons, so the last one splits.
pub fn parse_citation(inner: &str) -> Option<(String, i64)> {
    let (doc_id, index) = inner.rsplit_once(':')?;
    let known = doc_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
    let index: i64 = index.parse().ok()?;
    (!doc_id.is_empty() && doc_id.len() <= 128 && known && index >= 0)
        .then(|| (doc_id.to_owned(), index))
}

fn citation_links(text: &str) -> Vec<TextLink> {
    const OPEN: &str = "[cite:";
    let mut links = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(OPEN).map(|at| at + from) {
        let inner = at + OPEN.len();
        let Some(end) = text[inner..].find(']').map(|end| end + inner) else {
            break;
        };
        if let Some((doc_id, index)) = parse_citation(&text[inner..end]) {
            links.push(
                TextLink::new(at..end + 1, format!("{CITE}{doc_id}:{index}"))
                    .text(format!("Source {}", index + 1)),
            );
        }
        from = end + 1;
    }
    links
}

/// Handwritten notes (`:::hand` to `:::`) read as a quote here, or as plain text when the
/// owner turned them off. Text inside code fences is left alone.
pub fn unfold_notes(source: &str, quoted: bool, streaming: bool) -> String {
    if !source.contains(":::hand") {
        return source.to_owned();
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut fenced = false;
    let mut at = 0;
    while at < lines.len() {
        let current = lines[at];
        let trimmed = current.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        if !fenced && trimmed == ":::hand" {
            let close = lines[at + 1..].iter().position(|l| l.trim() == ":::");
            if close.is_some() || streaming {
                let end = close.map_or(lines.len(), |close| at + 1 + close);
                out.push(String::new());
                for note in &lines[at + 1..end] {
                    out.push(if quoted {
                        format!("> {note}  ")
                    } else {
                        (*note).to_owned()
                    });
                }
                out.push(String::new());
                at = end + 1;
                continue;
            }
        }
        out.push(current.to_owned());
        at += 1;
    }
    out.join("\n")
}

/// A code block with its language and a copy button. `copied` names the button that
/// was just pressed; the frame is cached by the kit, so it cannot read the app itself.
fn framed(k: &Kit, message: &str, copied: Option<&str>, body: El, frame: &CodeFrame<'_>) -> El {
    let key = format!("code-{message}-{}", frame.index);
    let mut head = row()
        .w_full()
        .h(32.0)
        .items_center()
        .pl(12.0)
        .pr(4.0)
        .child(line(
            frame.language.unwrap_or("text").to_owned(),
            k.ty.small,
            k.c.text_muted,
        ))
        .child(row().grow(1.0));
    // A block still arriving would copy as a broken snippet.
    if !frame.open {
        let done = copied == Some(key.as_str());
        head = head.child(copy_pill(
            k,
            done,
            key,
            "Copy code",
            frame.source.to_owned(),
        ));
    }
    col()
        .w_full()
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .clip_rounded(k.radius.md)
        .child(head)
        .child(body)
}

/// A ghost button that copies `value` and says so for a moment.
fn copy_pill(k: &Kit, done: bool, key: String, label: &str, value: String) -> El {
    let flag = key.clone();
    Button::new(if done { "Copied" } else { "Copy" })
        .help(if done {
            "Copied".to_owned()
        } else {
            label.to_owned()
        })
        .variant(ButtonVariant::Ghost)
        .icon(if done { &icons::CHECK } else { &icons::COPY })
        .on_press(move |s: &mut App, tx: &mut Tx| {
            tx.copy(value.clone());
            mark_copied(s, &flag);
        })
        .build(k)
        .key(key)
}

pub fn mark_copied(s: &mut App, key: &str) {
    room_mut(s).copied = Some((key.to_owned(), helpers::now_ms() + COPIED_MS));
}

pub fn is_copied(s: &App, key: &str) -> bool {
    room(s)
        .copied
        .as_ref()
        .is_some_and(|(copied, until)| copied == key && *until > helpers::now_ms())
}

/// The markdown of one message.
pub fn view(s: &App, k: &Kit, id: &str, source: &str, streaming: bool, find: &str) -> El {
    let source = unfold_notes(source, s.session.prefs.handwritten_notes, streaming);
    let hits = (!find.is_empty()).then(|| {
        // Parsed like the view below, so a match is marked where it is drawn.
        rune_kit::markdown::find_with(
            &source,
            find,
            Case::Insensitive,
            Dialect::new().html_as_text(true),
        )
    });
    // The code header depends on what was copied, so that is part of its cache key.
    let copied = room(s)
        .copied
        .as_ref()
        .filter(|(key, _)| key.starts_with(&format!("code-{id}-")) && is_copied(s, key))
        .map(|(key, _)| key.clone());
    let frames = {
        let (k, id) = (k.clone(), id.to_owned());
        let marks: Rc<Option<String>> = Rc::new(copied.clone());
        move |body: El, frame: &CodeFrame<'_>| {
            framed(&k, &id, marks.as_ref().as_deref(), body, frame)
        }
    };
    let (chip_bg, chip_fg) = (k.c.layer_02, k.c.text_accent);
    let mut markdown = Markdown::new(source)
        .key(format!("md-{id}"))
        .streaming(streaming)
        .selectable(true)
        .wrap_anywhere(true)
        .scroll_wide(true)
        .html_as_text(true)
        .missing_image(MissingImage::AltText)
        .link_menu(false)
        .code_frame(frames)
        .code_frame_key((copied, streaming))
        .text_links("cite", citation_links)
        .link_pill(move |target| {
            target.starts_with(CITE).then(|| {
                (
                    PillStyle::new()
                        .bg(chip_bg)
                        .fg(chip_fg)
                        .radius(6.0)
                        .pad_x(6.0),
                    None,
                )
            })
        })
        .link_pill_key(s.session.theme as u8)
        .on_link(open_link);
    if let Some(hits) = hits {
        markdown = markdown.highlights(hits);
    }
    markdown.build(k)
}

/// Opens a citation, or an https page in the browser. Anything else does nothing.
fn open_link(s: &mut App, target: &str) {
    if let Some(inner) = target.strip_prefix(CITE) {
        if let Some((doc_id, index)) = parse_citation(inner) {
            open_citation(s, doc_id, index);
        }
    } else if let Some(url) = safe_chat_link(target) {
        s.session.open_in_browser(url);
    }
}

/// Shows the source and asks the server for it on its own thread. `Session` has no
/// operation for one passage, so the request is made here with the same client.
fn open_citation(s: &mut App, doc_id: String, chunk_idx: i64) {
    let answer = Arc::new(Mutex::new(None));
    s.ui.chat.citation = Some(Citation {
        doc_id: doc_id.clone(),
        chunk_idx,
        answer: Arc::clone(&answer),
    });
    let endpoint = s.session.server.clone();
    let token = SecretString::new(s.session.token.clone());
    let reply = Arc::clone(&answer);
    let spawned = std::thread::Builder::new()
        .name("serabot-citation".into())
        .spawn(move || {
            let result = url::Url::parse(&endpoint)
                .map_err(|_| "The server address is not valid.".to_owned())
                .and_then(|url| ApiClient::new(url, token).map_err(|e| e.to_string()))
                .and_then(|api| {
                    api.get_document_chunk(&doc_id, chunk_idx)
                        .map_err(|e| e.to_string())
                });
            *reply.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        });
    if spawned.is_err() {
        *answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(Err(
            "The source could not be requested. Try again.".to_owned(),
        ));
    }
}

pub fn citation_overlay(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) {
    let Some(citation) = &s.ui.chat.citation else {
        return;
    };
    let answer = citation
        .answer
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let body = match answer.as_ref() {
        None => {
            cx.wake_at_unix(helpers::now_ms() + 150);
            col()
                .w_full()
                .gap(10.0)
                .label("Loading the source")
                .child(Skeleton::new().width(220.0).height(16.0).build(k))
                .child(Skeleton::new().lines(4).build(k))
        }
        Some(Err(message)) => {
            let (doc_id, index) = (citation.doc_id.clone(), citation.chunk_idx);
            Callout::danger()
                .title("Could not load this source")
                .description(helpers::plain(message))
                .action(helpers::button(
                    k,
                    "Try again",
                    ButtonVariant::Neutral,
                    move |s| open_citation(s, doc_id.clone(), index),
                ))
                .build(k)
        }
        Some(Ok(chunk)) => passage(k, chunk),
    };
    Dialog::new("citation", "Source")
        .open(true)
        .width(560.0)
        .child(body)
        .on_close(|s: &mut App| s.ui.chat.citation = None)
        .build(k, layer);
}

fn passage(k: &Kit, chunk: &DocumentChunk) -> El {
    let mut body = col().w_full().gap(12.0).child(
        col()
            .w_full()
            .gap(2.0)
            .child(para(
                chunk.document_title.clone(),
                k.ty.body_medium,
                k.c.text_base,
            ))
            .child(para(
                format!(
                    "Page {} · passage {} of {}",
                    chunk.page,
                    chunk.chunk_idx + 1,
                    chunk.total_chunks
                ),
                k.ty.small,
                k.c.text_muted,
            )),
    );
    if !chunk.preceding_text.trim().is_empty() {
        body = body.child(para(chunk.preceding_text.clone(), k.ty.ui, k.c.text_faint));
    }
    body = body.child(
        col()
            .w_full()
            .padding(12.0)
            .radius(k.radius.md)
            .fill(k.c.layer_02)
            .child(para(chunk.text.clone(), k.ty.body, k.c.text_base).selectable(true)),
    );
    if !chunk.following_text.trim().is_empty() {
        body = body.child(para(chunk.following_text.clone(), k.ty.ui, k.c.text_faint));
    }
    let hash: String = chunk.document_sha256.chars().take(12).collect();
    body.child(line(
        format!("File fingerprint {hash}"),
        k.ty.small,
        k.c.text_faint,
    ))
}
