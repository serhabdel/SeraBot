//! All chats: history grouped by day, kind filters, a local filter, a search
//! through every message, rename, archive and restore, and Markdown export of
//! the open chat.

use rune::{Cx, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Skeleton, TextInput};
use serabot_desktop::bot_chats::{HistoryDateGroup, history_date_group};
use serabot_desktop::chat_feed::{unread_badge, unread_label};
use serabot_desktop::session::{Section, ToastTone};
use serabot_desktop::{ApiClient, ConversationSearchHit, ConversationSummary};

use crate::app::pages::bots::{self, Fetch, today};
use crate::app::{App, Scene, icons, shell, widgets};

const KINDS: [(&str, &str); 4] = [
    ("direct", "Direct"),
    ("room", "Room"),
    ("group", "Group"),
    ("section", "Section"),
];

#[derive(Default)]
pub struct State {
    search: TextEdit,
    kind: Option<&'static str>,
    rename: Option<(String, TextEdit)>,
    /// The chat whose archive waits for its confirmation.
    confirm: Option<String>,
    archived: bool,
    hits: Fetch<Vec<ConversationSearchHit>>,
}

fn scene(app: &mut App) {
    shell::signed_in(app, Section::Conversations);
    bots::seed(app);
}

pub const SCENES: &[Scene] = &[
    ("conversations", scene),
    ("conversations-empty", |app| {
        shell::signed_in(app, Section::Conversations);
        app.session.state.conversations_loaded = true;
    }),
    ("conversations-loading", |app| {
        shell::signed_in(app, Section::Conversations);
    }),
    ("conversations-search", |app| {
        scene(app);
        app.ui.conversations.search = TextEdit::new("draft");
        let hit = serde_json::from_value(serde_json::json!({
            "conversation_id": "room:launch", "title": "Launch team", "role": "assistant",
            "snippet": "The draft is ready to read before Friday.",
            "created_at": "2026-01-12T10:30:00Z",
        }))
        .expect("synthetic hit");
        app.ui.conversations.hits.set("draft", Ok(vec![hit]));
    }),
    ("conversations-confirm", |app| {
        scene(app);
        app.ui.conversations.confirm = Some("room:launch".into());
    }),
];

/// Search every message, off the window thread.
fn search_messages(app: &mut App) {
    let query = app.ui.conversations.search.text.trim().to_owned();
    if query.chars().count() < 2 {
        return;
    }
    let Some(credentials) = app.session.credentials.clone() else {
        return;
    };
    let ask = query.clone();
    app.ui.conversations.hits.start(query, move || {
        ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
            .and_then(|client| client.search_conversations(&ask, None, 15))
            .map_err(|error| error.to_string())
    });
}

fn open_chat(app: &mut App, id: &str) {
    app.session.open_section(Section::Chat);
    app.session.open_conversation(id.to_owned());
}

fn finish_rename(app: &mut App) {
    let Some((id, edit)) = app.ui.conversations.rename.take() else {
        return;
    };
    let title = edit.text.trim().to_owned();
    if title.is_empty() {
        app.session
            .push_toast(ToastTone::Warn, "A name is required.");
        app.ui.conversations.rename = Some((id, edit));
        return;
    }
    app.session.rename_conversation(id, title);
}

/// The snippet with the searched words picked out.
fn snippet(k: &Kit, value: &str, query: &str) -> El {
    let lower = value.to_ascii_lowercase();
    let needle = query.to_ascii_lowercase();
    let part = |part: &str, hit: bool| {
        text(part.to_owned())
            .font(if hit { k.ty.ui_medium } else { k.ty.ui })
            .color(if hit { k.c.text_accent } else { k.c.text_muted })
    };
    match lower.find(&needle).filter(|_| !needle.is_empty()) {
        // Long snippets stay one plain wrapped paragraph.
        Some(at) if value.chars().count() <= 80 => {
            let end = at + needle.len();
            row()
                .w_full()
                .child(part(&value[..at], false))
                .child(part(&value[at..end], true))
                .child(part(&value[end..], false))
        }
        _ => part(value, false).wrap().w_full(),
    }
}

fn message_hits(app: &App, k: &Kit, query: &str) -> Vec<El> {
    let fetch = &app.ui.conversations.hits;
    if fetch.key != query {
        return if query.chars().count() < 2 {
            Vec::new()
        } else {
            vec![
                row().child(
                    Button::new("Search messages")
                        .variant(ButtonVariant::Neutral)
                        .on_press(search_messages)
                        .build(k),
                ),
            ]
        };
    }
    let mut out = vec![widgets::section_title(k, "Messages")];
    match fetch.result() {
        None => out.push(widgets::muted(k, "Searching messages\u{2026}")),
        Some(Err(error)) => out.push(widgets::failed(
            k,
            &format!("Messages could not be searched. {error}"),
            search_messages,
        )),
        Some(Ok(hits)) if hits.is_empty() => {
            out.push(widgets::muted(k, "No message contains that."));
        }
        Some(Ok(hits)) => {
            for (at, hit) in hits.into_iter().enumerate() {
                let id = hit.conversation_id.clone();
                let title = if hit.title.trim().is_empty() {
                    app.session
                        .state
                        .conversations
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| app.session.conversation_label(c))
                        .unwrap_or_else(|| "Chat".into())
                } else {
                    hit.title.clone()
                };
                let who = if hit.role == "user" { "You" } else { "Bot" };
                out.push(
                    col()
                        .key(format!("hit-{at}"))
                        .w_full()
                        .gap(2.0)
                        .px(8.0)
                        .py(6.0)
                        .radius(k.radius.md)
                        .label(format!("Open match in {title}"))
                        .hover_fill(k.c.hover)
                        .on_press(move |s: &mut App| open_chat(s, &id))
                        .child(
                            text(format!(
                                "{title} \u{b7} {who} \u{b7} {}",
                                hit.created_at.get(..10).unwrap_or_default()
                            ))
                            .font(k.ty.small)
                            .color(k.c.text_base)
                            .truncate(),
                        )
                        .child(snippet(k, &hit.snippet, query)),
                );
            }
        }
    }
    out
}

fn chat_row(app: &App, k: &Kit, chat: &ConversationSummary, archived: bool) -> El {
    let session = &app.session;
    let view = &app.ui.conversations;
    let id = chat.id.clone();
    let title = session.conversation_label(chat);
    if let Some((target, edit)) = &view.rename
        && *target == id
    {
        return row()
            .key(format!("rename-{id}"))
            .w_full()
            .gap(8.0)
            .items_center()
            .py(4.0)
            .child(
                el().grow(1.0).min_w(0.0).child(
                    TextInput::new(edit)
                        .label(format!("Rename {title}"))
                        .on_edit(|s: &mut App| {
                            &mut s.ui.conversations.rename.get_or_insert_default().1
                        })
                        .on_submit(|s: &mut App, _: &mut Tx| finish_rename(s))
                        .on_key(|s: &mut App, event, _: &mut Tx| {
                            let escape = event.key == rune::Key::Escape;
                            if escape {
                                s.ui.conversations.rename = None;
                            }
                            escape
                        })
                        .build(k),
                ),
            )
            .child(
                Button::new("Save")
                    .variant(ButtonVariant::Neutral)
                    .on_press(finish_rename)
                    .build(k),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.conversations.rename = None)
                    .build(k),
            );
    }
    let active = session.conversation == id;
    let mut meta = vec![
        KINDS
            .iter()
            .find(|(key, _)| *key == chat.normalized_kind())
            .map_or(chat.normalized_kind(), |(_, label)| *label)
            .to_owned(),
    ];
    if let Some(parent) = chat.parent_id.as_deref().and_then(|parent| {
        session
            .state
            .conversations
            .iter()
            .find(|c| c.id == parent)
    }) {
        meta.push(format!("in {}", session.conversation_label(parent)));
    }
    meta.push(chat.updated_at.get(..10).unwrap_or_default().to_owned());
    if active {
        meta.push("Open now".into());
        let running = serabot_desktop::runs::active_count(&session.state.runs.rows);
        let failed = serabot_desktop::runs::needs_attention(&session.state.runs.rows);
        if running > 0 {
            meta.push(format!("{running} running"));
        }
        if failed > 0 {
            meta.push(format!("{failed} need attention"));
        }
    }
    let preview = session.conversation_list_subtitle(chat);
    let mut copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(
            text(meta.join(" \u{b7} "))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    if !preview.is_empty() {
        copy = copy.child(
            text(preview)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    }
    let mut press = row()
        .key(format!("open-{id}"))
        .grow(1.0)
        .min_w(0.0)
        .min_h(44.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .py(6.0)
        .radius(k.radius.md)
        .label(title.clone())
        .a11y_selected(active)
        .child(copy);
    if !archived {
        let open = id.clone();
        press = press
            .hover_fill(k.c.hover)
            .on_press(move |s: &mut App| open_chat(s, &open));
    }
    if let Some(count) = unread_badge(chat.unread_count) {
        press = press.child(
            el().px(6.0)
                .radius(k.radius.md)
                .fill(k.c.layer_02)
                .label(unread_label(chat.unread_count))
                .child(text(count).font(k.ty.small_medium).color(k.c.text_accent)),
        );
    }
    let mut actions = row().gap(4.0).items_center();
    let ghost = |label: &str, what: &str, run: Box<dyn Fn(&mut App)>| {
        Button::new(label.to_owned())
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut App| run(s))
            .build(k)
            .key(format!("{what}-{}", chat.id))
            .label(format!("{label} {title}"))
    };
    if archived {
        let target = id.clone();
        actions = actions.child(ghost(
            "Restore",
            "restore",
            Box::new(move |s| {
                s.session.unarchive_conversation(target.clone());
                s.session.push_toast(ToastTone::Ok, "Restored.");
            }),
        ));
    } else if view.confirm.as_deref() == Some(id.as_str()) {
        let target = id.clone();
        actions = actions
            .child(
                Button::new("Confirm archive")
                    .variant(ButtonVariant::Danger)
                    .on_press(move |s: &mut App| {
                        s.ui.conversations.confirm = None;
                        s.session.archive_conversation(target.clone());
                    })
                    .build(k)
                    .key(format!("confirm-{id}")),
            )
            .child(ghost(
                "Cancel",
                "cancel",
                Box::new(|s| s.ui.conversations.confirm = None),
            ));
    } else {
        if active && !session.state.messages.is_empty() {
            actions = actions.child(
                Button::new("Copy as Markdown")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        if let Some(markdown) = s.session.conversation_markdown() {
                            tx.copy(markdown);
                            s.session.push_toast(
                                ToastTone::Ok,
                                "Copied conversation as Markdown.",
                            );
                        }
                    })
                    .build(k),
            );
        }
        let (target, name) = (id.clone(), title.clone());
        actions = actions.child(ghost(
            "Rename",
            "rename",
            Box::new(move |s| {
                s.ui.conversations.rename = Some((target.clone(), TextEdit::new(&name)));
            }),
        ));
        let target = id.clone();
        actions = actions.child(ghost(
            "Archive",
            "archive",
            Box::new(move |s| s.ui.conversations.confirm = Some(target.clone())),
        ));
    }
    row()
        .w_full()
        .items_center()
        .gap(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
        .child(press)
        .child(actions)
}

pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    let session = &app.session;
    let state = &session.state;
    let view = &app.ui.conversations;
    view.hits.keep_awake(cx);
    let query = view.search.text.trim().to_owned();
    let needle = query.to_lowercase();

    let actions = row()
        .gap(8.0)
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.session.load_conversations())
                .build(k),
        )
        .child(
            Button::new("New conversation")
                .variant(ButtonVariant::Submit)
                .on_press(|s: &mut App| bots::open_new_chat(s, None))
                .build(k),
        );

    let mut filters = row().w_full().gap(4.0).flex_wrap();
    let chips = std::iter::once((None, "All"))
        .chain(KINDS.iter().map(|(key, label)| (Some(*key), *label)));
    for (key, label) in chips {
        let count = state
            .conversations
            .iter()
            .filter(|c| key.is_none_or(|k| c.normalized_kind() == k))
            .count();
        let active = view.kind == key;
        if key.is_some() && count == 0 && !active {
            continue;
        }
        filters = filters.child(
            Button::new(format!("{label} {count}"))
                .variant(if active {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .on_press(move |s: &mut App| s.ui.conversations.kind = key)
                .build(k)
                .key(format!("kind-{label}"))
                .a11y_selected(active),
        );
    }

    let search = TextInput::new(&view.search)
        .placeholder("Search by name, message, id or parent\u{2026}")
        .label("Search chats")
        .on_edit(|s: &mut App| &mut s.ui.conversations.search)
        .on_submit(|s: &mut App, _: &mut Tx| search_messages(s))
        .build(k);

    let mut blocks = vec![col().w_full().gap(8.0).child(search).child(filters)];

    let shown: Vec<&ConversationSummary> = state
        .conversations
        .iter()
        .filter(|c| view.kind.is_none_or(|kind| c.normalized_kind() == kind))
        .filter(|c| {
            if needle.is_empty() {
                return true;
            }
            let parent = c.parent_id.as_deref().unwrap_or_default();
            session.conversation_label(c).to_lowercase().contains(&needle)
                || session
                    .conversation_list_subtitle(c)
                    .to_lowercase()
                    .contains(&needle)
                || c.id.to_lowercase().contains(&needle)
                || parent.to_lowercase().contains(&needle)
        })
        .collect();

    if !state.conversations_loaded {
        blocks.push(
            col()
                .w_full()
                .gap(12.0)
                .label("Loading chats")
                .children((0..5).map(|_| Skeleton::new().height(40.0).build(k))),
        );
    } else if state.conversations.is_empty() {
        blocks.push(widgets::empty(
            k,
            &icons::CHAT,
            "No conversations yet",
            "Create a section, a group or a direct thread above, or start a chat from the Chat \
             tab.",
            Some(
                Button::new("Go to Chat")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut App| s.session.open_section(Section::Chat))
                    .build(k),
            ),
        ));
    } else if shown.is_empty() {
        blocks.push(widgets::empty(
            k,
            &icons::SEARCH,
            "No matching conversations",
            "Try clearing your search or kind filter.",
            Some(
                Button::new("Reset filters")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut App| {
                        s.ui.conversations.kind = None;
                        s.ui.conversations.search = TextEdit::new("");
                    })
                    .build(k),
            ),
        ));
    } else {
        let today = today();
        let mut list = col().w_full();
        for group in HistoryDateGroup::ALL {
            let mut rows: Vec<_> = shown
                .iter()
                .filter(|c| history_date_group(&c.updated_at, &today) == group)
                .collect();
            if rows.is_empty() {
                continue;
            }
            rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            list = list.child(
                el().pt(12.0).pb(4.0).child(
                    text(group.label())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
            );
            for chat in rows {
                list = list.child(chat_row(app, k, chat, false));
            }
        }
        blocks.push(list);
    }

    let hits = message_hits(app, k, &query);
    if !hits.is_empty() {
        blocks.push(col().w_full().gap(6.0).children(hits));
    }

    let mut archived = col().w_full().gap(4.0).child(
        row().child(
            Button::new(if view.archived {
                "Hide archived chats"
            } else {
                "Show archived chats"
            })
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut App| {
                s.ui.conversations.archived = !s.ui.conversations.archived;
                if s.ui.conversations.archived {
                    s.session.load_archived();
                }
            })
            .build(k),
        ),
    );
    if view.archived {
        if !state.archived_loaded {
            archived = archived.child(widgets::muted(k, "Loading archived chats\u{2026}"));
        } else if state.archived.is_empty() {
            archived = archived.child(widgets::muted(k, "Nothing is archived."));
        }
        for chat in &state.archived {
            archived = archived.child(chat_row(app, k, chat, true));
        }
    }
    blocks.push(archived);

    widgets::page_with(
        k,
        "All chats",
        "Every conversation: direct chats, group chats, folders and sections.",
        Some(actions),
        blocks,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::shell::test_support::{press, renders, runtime, shows};
    use serabot_desktop::session::Theme;

    #[test]
    fn every_scene_draws() {
        renders(SCENES);
    }

    #[test]
    fn the_kind_filter_narrows_the_list() {
        let mut rt = runtime(SCENES[0].1, (1280.0, 820.0), Theme::Dark);
        press(&mut rt, "kind-Room");
        assert_eq!(rt.state.ui.conversations.kind, Some("room"));
        assert!(shows(&rt, "Launch team"));
        assert!(!shows(&rt, "Demo folder"));
    }

    #[test]
    fn archiving_asks_first() {
        let mut rt = runtime(SCENES[0].1, (1280.0, 820.0), Theme::Dark);
        press(&mut rt, "archive-room:launch");
        assert_eq!(
            rt.state.ui.conversations.confirm.as_deref(),
            Some("room:launch")
        );
        press(&mut rt, "cancel-room:launch");
        assert!(rt.state.ui.conversations.confirm.is_none());
    }

    #[test]
    fn a_message_match_opens_its_chat() {
        let mut rt = runtime(SCENES[3].1, (1280.0, 1400.0), Theme::Dark);
        press(&mut rt, "hit-0");
        assert_eq!(rt.state.session.section, Section::Chat);
    }
}
