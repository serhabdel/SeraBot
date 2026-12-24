//! Monitoring sources: feeds the watcher reads.

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, Kit, TextInput};
use serabot_desktop::session::ToastTone;
use serabot_desktop::workflows::{self, MonitoringSource, WorkflowStatus};

use super::{Confirm, Filter, Selected, avatar, create, no_match, select, shared, status_pill};
use crate::app::{App, icons, widgets};

/// A feed URL being changed.
pub struct Draft {
    pub name: String,
    pub url: TextEdit,
    pub error: Option<String>,
}

pub(super) fn edit(s: &mut App, name: &str) {
    let url = s
        .session
        .state
        .workflows
        .sources
        .iter()
        .find(|source| source.name == name && source.own)
        .map(|source| source.url.clone().unwrap_or_default());
    if let Some(url) = url {
        s.ui.workflows.source_draft = Some(Draft {
            name: name.to_owned(),
            url: TextEdit::new(url),
            error: None,
        });
    }
}

fn save(s: &mut App) {
    let Some(draft) = s.ui.workflows.source_draft.as_mut() else {
        return;
    };
    let value = draft.url.text.trim().to_owned();
    if !workflows::is_valid_feed_url(&value) {
        draft.error = Some("Enter an http:// or https:// feed URL.".into());
        return;
    }
    let name = draft.name.clone();
    s.ui.workflows.source_draft = None;
    s.session.patch_source(name, None, Some(value));
}

pub(super) fn section(s: &App, k: &Kit, selected: Option<&Selected>) -> El {
    let state = &s.ui.workflows;
    let snapshot = &s.session.state.workflows;
    let shown: Vec<&MonitoringSource> = snapshot
        .sources
        .iter()
        .filter(|source| {
            let mode = match state.filter {
                Filter::All => true,
                Filter::Active => source.enabled,
                Filter::Failing => source.last_run.as_ref().is_some_and(|r| !r.ok),
            };
            let error = source
                .last_run
                .as_ref()
                .and_then(|r| r.error.as_deref())
                .unwrap_or("");
            mode && workflows::matches_workflow_filter(
                &state.query.text,
                &[
                    &source.name,
                    &source.kind,
                    source.url.as_deref().unwrap_or(""),
                    error,
                ],
            )
        })
        .collect();
    let actions = if snapshot.sources_supported {
        vec![shared::ghost(k, "Add feed", |s| create::open(s, true))]
    } else {
        vec![]
    };
    let count = shown.len();
    let body = if !snapshot.sources_supported {
        vec![widgets::empty(
            k,
            &icons::ALERT,
            "Sources unavailable",
            "This server does not offer monitoring sources yet. Update SeraBot to watch feeds.",
            None,
        )]
    } else if snapshot.sources.is_empty() {
        vec![widgets::empty(
            k,
            &icons::GLOBE,
            "No monitoring sources yet",
            "Add an RSS or Atom feed and Watcher will scan it on schedule.",
            Some(shared::button(k, "Add RSS feed", |s| create::open(s, true))),
        )]
    } else if shown.is_empty() {
        vec![no_match(k, "sources")]
    } else {
        let rows: Vec<El> = shown
            .into_iter()
            .map(|source| source_row(s, k, source, selected))
            .collect();
        vec![col().w_full().children(rows)]
    };
    shared::section(k, "Monitoring sources", Some(count), actions, body)
}

fn source_row(s: &App, k: &Kit, source: &MonitoringSource, selected: Option<&Selected>) -> El {
    let state = &s.ui.workflows;
    let name = source.name.clone();
    let now = workflows::now_secs();
    let when = source
        .last_run
        .as_ref()
        .and_then(|run| run.finished_at.as_deref().or(run.started_at.as_deref()))
        .map(|at| format!(" · {}", workflows::relative_time(at, now)))
        .unwrap_or_default();
    let last = match &source.last_run {
        Some(run) if run.ok && run.not_modified => format!("unchanged since the last read{when}"),
        Some(run) if run.ok => format!("{} items{when}", run.items_seen.max(0)),
        Some(run) => run.error.clone().unwrap_or_else(|| "run error".into()),
        None => "not checked yet".into(),
    };
    let watcher = s.session.bot_display_name("watcher");
    let host = source.url.as_deref().map_or_else(
        || "Server-managed URL".to_owned(),
        |url| workflows::source_host(url).unwrap_or_else(|| url.to_owned()),
    );
    let status = workflows::source_status(source);

    let mut head = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(avatar(k, s.session.bot_avatar("watcher"), &watcher))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(source.name.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(shared::small(
                    k,
                    format!(
                        "{watcher} · {host} · {} · {}",
                        source.kind,
                        if source.own {
                            "your feed"
                        } else {
                            "shared feed"
                        }
                    ),
                )),
        );
    if source
        .last_run
        .as_ref()
        .is_some_and(|r| r.ok && r.not_modified)
    {
        head = head.child(
            shared::status(k, &icons::CHECK, "Unchanged (304)", k.c.text_muted)
                .help("Skipped: the server answered 304 Not Modified"),
        );
    }
    head = head.child(status_pill(k, status));

    let mut block = col()
        .key(format!("source-{}", source.name))
        .w_full()
        .gap(8.0)
        .py(10.0)
        .child(head)
        .child(if status == WorkflowStatus::Failed {
            shared::error_line(k, &format!("Last check: {last}"))
        } else {
            shared::faint(k, format!("Last check: {last}"))
        });

    let toggle = name.clone();
    let enabled = source.enabled;
    let flow = name.clone();
    let mut actions = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(
            shared::ghost(k, if enabled { "Pause" } else { "Resume" }, move |s| {
                s.session.patch_source(toggle.clone(), Some(!enabled), None);
            })
            .key(format!("toggle-{}", source.name)),
        )
        .child(
            shared::ghost(k, "Show flow", move |s| {
                select(s, Selected::Source(flow.clone()))
            })
            .a11y_selected(selected == Some(&Selected::Source(name.clone())))
            .key(format!("flow-{}", source.name)),
        );
    if let Some(url) = source.url.clone() {
        actions = actions.child(
            Button::new("Copy URL")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    tx.copy(url.clone());
                    s.session.push_toast(ToastTone::Ok, "Feed URL copied.");
                })
                .build(k)
                .key(format!("copy-{}", source.name)),
        );
    }
    let draft = state
        .source_draft
        .as_ref()
        .filter(|d| d.name == source.name);
    if source.own {
        let open = name.clone();
        let editing = draft.is_some();
        actions = actions.child(
            shared::ghost(k, if editing { "Close" } else { "Edit URL" }, move |s| {
                if editing {
                    s.ui.workflows.source_draft = None;
                } else {
                    edit(s, &open);
                }
            })
            .key(format!("edit-{}", source.name)),
        );
        actions = actions.child(el().grow(1.0));
        if state.confirm == Some(Confirm::Source(name.clone())) {
            let delete = name.clone();
            actions = actions
                .child(
                    Button::new("Confirm delete")
                        .variant(ButtonVariant::Danger)
                        .on_press(move |s: &mut App| {
                            s.ui.workflows.confirm = None;
                            s.session.delete_feed(delete.clone());
                        })
                        .build(k)
                        .key(format!("confirm-{}", source.name)),
                )
                .child(
                    shared::ghost(k, "Keep", |s| s.ui.workflows.confirm = None)
                        .key(format!("keep-{}", source.name)),
                );
        } else {
            let ask = name.clone();
            actions = actions.child(
                IconButton::new(&icons::TRASH)
                    .label(format!("Delete {}", source.name))
                    .on_press(move |s: &mut App| {
                        s.ui.workflows.confirm = Some(Confirm::Source(ask.clone()));
                    })
                    .build(k)
                    .key(format!("delete-{}", source.name)),
            );
        }
    }
    block = block.child(actions);
    if let Some(draft) = draft {
        let value = draft.url.text.trim();
        let dirty = value != source.url.as_deref().unwrap_or("");
        block = block.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(&draft.url)
                            .placeholder("https://example.invalid/feed.xml")
                            .label(format!("Feed URL for {}", source.name))
                            .width(None)
                            .on_edit_opt(|s: &mut App| {
                                s.ui.workflows.source_draft.as_mut().map(|d| &mut d.url)
                            })
                            .on_submit(|s: &mut App, _| save(s))
                            .build(k)
                            .key("source-url"),
                    ),
                )
                .child(
                    Button::new("Save URL")
                        .variant(ButtonVariant::Neutral)
                        .disabled(!dirty || !workflows::is_valid_feed_url(value))
                        .on_press(save)
                        .build(k),
                ),
        );
        block = block.child(shared::faint(
            k,
            "Only http:// and https:// feed addresses are allowed.",
        ));
        if let Some(error) = &draft.error {
            block = block.child(shared::error_line(k, error));
        }
    }
    block.child(shared::divider(k))
}
