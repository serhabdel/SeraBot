//! What SeraBot remembers: facts, facets, editing, forgetting and the weekly
//! review queue.

mod model;
mod review;
#[cfg(test)]
mod tests;

use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Kit, SegmentedControl, Select, Skeleton, TextArea,
    TextInput,
};
use serabot_desktop::MemoryEntry;
use serabot_desktop::session::{Section, Session};

use super::logs::wake_in;
use crate::app::{App, Scene, icons, shell, widgets};
use model::{Facets, MAX_MEMORY_CHARS};

#[derive(Default)]
pub struct State {
    pub composing: bool,
    pub draft_error: Option<&'static str>,
    pub content: TextEdit,
    pub source: TextEdit,
    pub search: TextEdit,
    pub edit: TextEdit,
    pub facets: Facets,
    /// Which facet or kind menu is open.
    pub menu: Option<&'static str>,
    pub review: review::Review,
}

pub const SCENES: &[Scene] = &[
    ("memory", |app| {
        seed(app);
        app.ui.memory.review.preload(review::sample());
    }),
    ("memory-empty", |app| {
        seed(app);
        app.session.state.memories.clear();
        app.session.state.memory_stats = None;
        app.ui.memory.review.preload(Vec::new());
    }),
    ("memory-loading", |app| {
        shell::signed_in(app, Section::Memory);
    }),
    ("memory-failed", |app| {
        shell::signed_in(app, Section::Memory);
        app.session.section_load_error = Some("The server did not answer.".into());
        app.ui
            .memory
            .review
            .fail("Not connected to the server.".into());
    }),
    ("memory-add", |app| {
        seed(app);
        app.ui.memory.review.preload(Vec::new());
        app.ui.memory.composing = true;
    }),
    ("memory-forget", |app| {
        seed(app);
        app.ui.memory.review.preload(Vec::new());
        app.session.memory.delete_confirm = Some("m1".into());
    }),
    ("memory-edit", |app| {
        seed(app);
        app.ui.memory.review.preload(Vec::new());
        app.session
            .begin_memory_edit("m1".into(), "Invoices go out on the first working day.");
        app.ui.memory.edit = TextEdit::new("Invoices go out on the first working day.");
    }),
];

fn seed(app: &mut App) {
    shell::signed_in(app, Section::Memory);
    app.session.state.memories = model::sample();
    app.session.state.memories_loaded = true;
    app.session.state.memory_stats = Some(model::sample_stats());
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let state = &s.ui.memory;
    let data = &s.session.state;
    wake_in(cx, if data.memories_loaded { 800 } else { 200 });
    state.review.wake(cx);

    let actions = row()
        .gap(8.0)
        .child(
            Button::new("Refresh")
                .icon(&icons::REFRESH)
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.session.load_memories())
                .build(k),
        )
        .child(
            Button::new(if state.composing {
                "Close"
            } else {
                "Add memory"
            })
            .variant(if state.composing {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Submit
            })
            .on_press(toggle_composer)
            .build(k)
            .key("memory-add"),
        );

    let mut blocks = Vec::new();
    if let Some(error) = data.error.as_deref() {
        blocks.push(alert(k, error));
    }
    if let Some(done) = state.review.reload_marker() {
        blocks.push(done);
    }
    blocks.push(stats(s, k));
    blocks.push(review::card(s, k));
    if state.composing {
        blocks.push(composer(s, k, layer));
    }
    blocks.push(filters(s, k, layer));
    list(s, k, &mut blocks);

    widgets::page_with(
        k,
        "Memory",
        &model::header(data.memory_stats.as_ref()),
        Some(actions),
        blocks,
    )
    .on_mount(|s: &mut App, _: &mut Tx| {
        s.ui.memory.search = TextEdit::new(s.session.memory.query.clone());
        let creds = s.session.credentials.clone();
        if !s.ui.memory.review.loaded() {
            s.ui.memory.review.load(creds);
        }
    })
}

fn alert(k: &Kit, message: &str) -> El {
    row()
        .w_full()
        .role("alert")
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.danger.bg)
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

fn stats(s: &App, k: &Kit) -> El {
    let data = &s.session.state;
    if !data.memories_loaded && data.memory_stats.is_none() {
        return row()
            .w_full()
            .gap(12.0)
            .label("Loading counts")
            .children((0..4).map(|i| {
                Skeleton::new()
                    .build(k)
                    .key(format!("memory-stat-{i}"))
                    .h(64.0)
                    .grow(1.0)
            }));
    }
    let review = s.ui.memory.review.counts();
    let summary = model::summary(data.memory_stats.as_ref(), &data.memories, model::today());
    let (flagged, flagged_hint) = match review {
        Some((total, conflicts)) if conflicts > 0 => (
            total as i64,
            format!(
                "{conflicts} potential conflict{}",
                if conflicts == 1 { "" } else { "s" }
            ),
        ),
        _ if summary.pending > 0 => (
            review.map_or(summary.pending, |r| r.0 as i64),
            format!("{} awaiting approval", summary.pending),
        ),
        Some((total, _)) => (total as i64, "No conflicts detected".into()),
        None => (summary.pending, "Weekly audit active".into()),
    };
    let tile = |label: &str, value: String, hint: String| {
        col()
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .gap(2.0)
            .padding(12.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .label(format!("{label}: {value}. {hint}"))
            .child(text(label.to_owned()).font(k.ty.small).color(k.c.text_muted))
            .child(text(value).font(k.ty.body_medium).color(k.c.text_base))
            .child(
                text(hint)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate(),
            )
    };
    row()
        .w_full()
        .items_stretch()
        .gap(8.0)
        .child(tile(
            "Active facts",
            summary.active.to_string(),
            format!("{} saved, {} learned", summary.saved, summary.learned),
        ))
        .child(tile(
            "Bots using memory",
            summary.bots.to_string(),
            summary.top_bot,
        ))
        .child(tile(
            "Added in 7 days",
            summary.recent.to_string(),
            format!("of {} loaded facts", data.memories.len()),
        ))
        .child(tile(
            "Flagged and conflicts",
            flagged.to_string(),
            flagged_hint,
        ))
}

fn toggle_composer(s: &mut App) {
    let page = &mut s.ui.memory;
    page.composing = !page.composing;
    page.draft_error = None;
    if page.composing {
        page.content = TextEdit::new(s.session.memory.content.clone());
        page.source = TextEdit::new(s.session.memory.source.clone());
    }
}

fn save_new(s: &mut App) {
    match model::validate(&s.ui.memory.content.text) {
        Ok(()) => {
            s.session.memory.content = s.ui.memory.content.text.clone();
            s.ui.memory.draft_error = None;
            s.ui.memory.composing = false;
            s.session.add_memory();
        }
        Err(message) => s.ui.memory.draft_error = Some(message),
    }
}

fn composer(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let state = &s.ui.memory;
    let chars = state.content.text.trim().chars().count();
    let mut fields = col().w_full().gap(8.0).child(
        TextArea::new(&state.content)
            .label("What should be remembered?")
            .placeholder("A durable preference, fact, decision, context or note")
            .return_inserts_newline(true)
            .on_edit(|s: &mut App| &mut s.ui.memory.content)
            .on_change(|s: &mut App, _| {
                s.ui.memory.draft_error = None;
                s.session.memory.content = s.ui.memory.content.text.clone();
            })
            .on_key(|s: &mut App, event: &KeyEvent, _| match event.key {
                Key::Escape => {
                    s.ui.memory.composing = false;
                    true
                }
                Key::Enter if event.mods.cmd => {
                    save_new(s);
                    true
                }
                _ => false,
            })
            .build(k),
    );
    if let Some(message) = state.draft_error {
        fields = fields.child(
            text(message)
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    } else if chars > 3_500 {
        fields = fields.child(
            text(format!("{chars}/{MAX_MEMORY_CHARS}"))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    let kinds = Session::memory_kinds();
    let kind = Select::new("memory-kind", kinds)
        .label("Kind")
        .current(Some(s.session.memory.kind.as_str()))
        .width(160.0)
        .open(state.menu == Some("kind"))
        .on_toggle(|s: &mut App| toggle_menu(s, "kind"))
        .on_close(|s: &mut App| s.ui.memory.menu = None)
        .on_choose(|s: &mut App, value, _| {
            s.session.memory.kind = value.to_owned();
            s.ui.memory.menu = None;
        })
        .build(k, layer);
    let footer = row()
        .w_full()
        .items_end()
        .gap(8.0)
        .child(kind)
        .child(
            TextInput::new(&state.source)
                .label("Source")
                .placeholder("Source")
                .on_edit(|s: &mut App| &mut s.ui.memory.source)
                .on_change(|s: &mut App, _| {
                    s.session.memory.source = s.ui.memory.source.text.clone();
                })
                .build(k)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.memory.composing = false)
                .build(k),
        )
        .child(
            Button::new("Save memory")
                .variant(ButtonVariant::Neutral)
                .disabled(model::validate(&state.content.text).is_err())
                .on_press(save_new)
                .build(k),
        );
    widgets::panel(
        k,
        vec![widgets::section_title(k, "Save a new fact"), fields, footer],
    )
}

fn toggle_menu(s: &mut App, name: &'static str) {
    s.ui.memory.menu = if s.ui.memory.menu == Some(name) {
        None
    } else {
        Some(name)
    };
}

fn search(s: &mut App) {
    s.session.memory.query = s.ui.memory.search.text.clone();
    s.session.load_memories();
}

fn clear_search(s: &mut App) {
    s.ui.memory.search = TextEdit::default();
    search(s);
}

fn clear_all(s: &mut App) {
    s.ui.memory.facets = Facets::default();
    s.ui.memory.search = TextEdit::default();
    s.session.memory.query.clear();
    s.session.set_memory_filter("all");
}

fn filters(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let state = &s.ui.memory;
    let memories = &s.session.state.memories;
    let mut bar = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            TextInput::new(&state.search)
                .label("Search memories")
                .placeholder("Search all of your memory, including old facts")
                .on_edit(|s: &mut App| &mut s.ui.memory.search)
                .on_change(|s: &mut App, _| {
                    s.session.memory.query = s.ui.memory.search.text.clone();
                })
                .on_submit(|s: &mut App, _| search(s))
                .on_key(|s: &mut App, event: &KeyEvent, _| {
                    if event.key == Key::Escape && !s.ui.memory.search.text.is_empty() {
                        clear_search(s);
                        return true;
                    }
                    false
                })
                .build(k)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Search")
                .variant(ButtonVariant::Neutral)
                .on_press(search)
                .build(k),
        );
    if !state.search.text.trim().is_empty() {
        bar = bar.child(
            Button::new("Clear")
                .variant(ButtonVariant::Ghost)
                .on_press(clear_search)
                .build(k),
        );
    }
    let selected = model::FILTERS
        .iter()
        .position(|(key, _)| *key == s.session.memory.filter);
    let labels: Vec<&str> = model::FILTERS.iter().map(|(_, label)| *label).collect();
    let status = SegmentedControl::new(&labels, selected)
        .key("memory-status")
        .label("Filter memories by status or origin")
        .fit()
        .on_pick(|s: &mut App, i, _| {
            if let Some((key, _)) = model::FILTERS.get(i) {
                s.session.set_memory_filter(key);
            }
        })
        .build(k);

    let mut block = col()
        .w_full()
        .gap(8.0)
        .child(bar)
        .child(row().w_full().child(status));

    if s.session.state.memories_loaded && !memories.is_empty() {
        let choices = model::facet_choices(memories, |id| s.session.bot_display_name(id));
        let mut facets = row().w_full().items_center().gap(8.0);
        for (name, label, list, current) in [
            ("kinds", "Kind", choices.kinds, state.facets.kind.clone()),
            ("bots", "Bot", choices.bots, state.facets.bot.clone()),
            ("dates", "Date", choices.dates, state.facets.date.clone()),
        ] {
            let labels: Vec<String> = list.iter().map(|(_, l)| l.clone()).collect();
            let chosen = list
                .iter()
                .find(|(key, _)| *key == current)
                .or_else(|| list.first())
                .map(|(_, l)| l.clone());
            facets = facets.child(
                Select::new(format!("memory-{name}"), &labels)
                    .label(label)
                    .current(chosen.as_deref())
                    .width(180.0)
                    .open(state.menu == Some(name))
                    .on_toggle(move |s: &mut App| toggle_menu(s, name))
                    .on_close(|s: &mut App| s.ui.memory.menu = None)
                    .on_choose(move |s: &mut App, value, _| {
                        if let Some((key, _)) = list.iter().find(|(_, l)| l == value) {
                            let facets = &mut s.ui.memory.facets;
                            match name {
                                "kinds" => facets.kind = key.clone(),
                                "bots" => facets.bot = key.clone(),
                                _ => facets.date = key.clone(),
                            }
                        }
                        s.ui.memory.menu = None;
                    })
                    .build(k, layer),
            );
        }
        if state.facets.active() {
            facets = facets.child(
                Button::new("Reset facets")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.memory.facets = Facets::default())
                    .build(k),
            );
        }
        block = block.child(facets);
    }
    block
}

fn list(s: &App, k: &Kit, blocks: &mut Vec<El>) {
    let data = &s.session.state;
    if !data.memories_loaded {
        if let Some(error) = s.session.section_load_error.as_deref() {
            blocks.push(widgets::failed(
                k,
                &format!("Could not load memories. {error}"),
                |s| s.session.retry_section_load(),
            ));
        } else {
            for i in 0..4 {
                blocks.push(
                    Skeleton::new()
                        .build(k)
                        .key(format!("memory-skeleton-{i}"))
                        .h(72.0)
                        .w_full(),
                );
            }
        }
        return;
    }
    let today = model::today();
    let facets = &s.ui.memory.facets;
    let shown: Vec<&MemoryEntry> = data
        .memories
        .iter()
        .filter(|m| facets.matches(m, today))
        .collect();
    if shown.is_empty() {
        let (title, detail, filtered) = model::empty_copy(
            &s.session.memory.filter,
            &s.session.memory.query,
            facets.active(),
        );
        let action = if filtered {
            Button::new("Clear filters")
                .variant(ButtonVariant::Neutral)
                .on_press(clear_all)
                .build(k)
        } else {
            Button::new("Write the first memory")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut App| {
                    if !s.ui.memory.composing {
                        toggle_composer(s);
                    }
                })
                .build(k)
        };
        blocks.push(widgets::empty(
            k,
            &icons::MEMORY,
            title,
            detail,
            Some(action),
        ));
        return;
    }
    blocks.push(
        text(if facets.active() {
            format!("{} of {} facts", shown.len(), data.memories.len())
        } else {
            format!("Showing {} facts", shown.len())
        })
        .font(k.ty.small)
        .color(k.c.text_muted),
    );
    let mut list = col().w_full().gap(0.0).role("list");
    for memory in shown {
        list = list.child(entry(s, k, memory));
    }
    blocks.push(list);
}

fn entry(s: &App, k: &Kit, memory: &MemoryEntry) -> El {
    let id = memory.id.clone();
    let pending = memory.status == "pending";
    let editing = s.session.memory.editing.as_deref() == Some(memory.id.as_str());
    let confirming = s.session.memory.delete_confirm.as_deref() == Some(memory.id.as_str());
    let badge = |label: String, variant: BadgeVariant| Badge::new(label).variant(variant).build(k);
    let learned = memory.origin == "extracted";
    let mut chips = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(badge(
            if learned { "Learned" } else { "Saved" }.into(),
            BadgeVariant::Subtle,
        ))
        .child(badge(memory.kind.clone(), BadgeVariant::Neutral));
    let bot = memory
        .bot
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    chips = chips.child(badge(
        bot.map_or_else(
            || "Owner".into(),
            |b| format!("@{}", s.session.bot_display_name(b)),
        ),
        BadgeVariant::Neutral,
    ));
    if memory.scope == "bot" {
        chips = chips.child(badge("Bot-only".into(), BadgeVariant::Neutral));
    }
    if memory.status == "superseded" {
        chips = chips.child(badge("Superseded".into(), BadgeVariant::Warning));
    }
    if model::expired(memory, model::today()) {
        chips = chips.child(badge("Expired".into(), BadgeVariant::Warning));
    }
    if pending {
        chips = chips.child(badge("To review".into(), BadgeVariant::Accent));
    }

    let mut item = col()
        .key(format!("memory-{}", memory.id))
        .w_full()
        .gap(6.0)
        .pt(4.0)
        .role("listitem")
        .child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(chips);

    if editing {
        let valid = model::validate(&s.ui.memory.edit.text).is_ok();
        item = item
            .child(
                TextArea::new(&s.ui.memory.edit)
                    .label("Memory wording")
                    .return_inserts_newline(true)
                    .on_edit(|s: &mut App| &mut s.ui.memory.edit)
                    .on_change(|s: &mut App, _| {
                        s.session.memory.edit_content = s.ui.memory.edit.text.clone();
                    })
                    .on_key(|s: &mut App, event: &KeyEvent, _| match event.key {
                        Key::Escape => {
                            s.session.cancel_memory_edit();
                            true
                        }
                        Key::Enter if event.mods.cmd => {
                            s.session.save_memory_edit();
                            true
                        }
                        _ => false,
                    })
                    .build(k),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .disabled(!valid)
                            .on_press(|s: &mut App| s.session.save_memory_edit())
                            .build(k)
                            .key(format!("save-{id}")),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Ghost)
                            .on_press(|s: &mut App| s.session.cancel_memory_edit())
                            .build(k)
                            .key(format!("cancel-{id}")),
                    ),
            );
    } else {
        item = item.child(
            text(memory.content.clone())
                .font(k.ty.body)
                .color(k.c.text_base)
                .selectable(true)
                .wrap(),
        );
    }

    let mut meta = vec![format!(
        "{:.0}% important",
        memory.importance.clamp(0.0, 1.0) * 100.0
    )];
    if !memory.source.trim().is_empty() {
        meta.push(memory.source.trim().to_owned());
    }
    meta.push(format!("added {}", model::stamp(&memory.created_at)));
    meta.push(match &memory.last_recalled_at {
        Some(at) => format!(
            "recalled {} ({} times)",
            model::stamp(at),
            memory.recall_count
        ),
        None => "not recalled yet".into(),
    });
    let mut footer = row().w_full().items_center().gap(8.0).child(
        text(meta.join(" · "))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    );
    if !editing {
        if confirming {
            let delete = id.clone();
            footer = footer
                .child(
                    text(if pending {
                        "Discard this memory?"
                    } else {
                        "Delete this memory?"
                    })
                    .font(k.ty.small_medium)
                    .color(k.c.text_base),
                )
                .child(
                    Button::new("Confirm delete")
                        .variant(ButtonVariant::Danger)
                        .on_press(move |s: &mut App| s.session.delete_memory(delete.clone()))
                        .build(k)
                        .key(format!("confirm-{id}")),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.session.memory.delete_confirm = None)
                        .build(k)
                        .key(format!("keep-{id}")),
                );
        } else {
            if pending {
                let approve = id.clone();
                footer = footer.child(
                    Button::new("Approve")
                        .variant(ButtonVariant::Neutral)
                        .on_press(move |s: &mut App| s.session.approve_memory(approve.clone()))
                        .build(k)
                        .key(format!("approve-{id}")),
                );
            }
            let edit = id.clone();
            let content = memory.content.clone();
            let ask = id.clone();
            footer = footer
                .child(
                    Button::new("Edit")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut App| {
                            s.ui.memory.edit = TextEdit::new(content.clone());
                            s.session.begin_memory_edit(edit.clone(), &content);
                        })
                        .build(k)
                        .key(format!("edit-{id}")),
                )
                .child(
                    Button::new(if pending { "Discard" } else { "Delete" })
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut App| {
                            s.session.memory.delete_confirm = Some(ask.clone())
                        })
                        .build(k)
                        .key(format!("delete-{id}")),
                );
        }
    }
    item.child(footer)
}
