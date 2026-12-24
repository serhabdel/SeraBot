//! The list and the board.

use rune::{El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Collapsible, IconButton, Kit};
use serabot_desktop::TaskEntry;

use super::{Draft, TaskStatusFilter, model, move_to};
use crate::app::pages::workflows::shared;
use crate::app::{App, icons, widgets};

/// What travels while a card is dragged between columns.
struct DraggedTask(String);

fn due_badge(k: &Kit, task: &TaskEntry, today: &str) -> Option<El> {
    let due = model::format_due_date(task.due.as_deref()?);
    Some(if model::is_overdue(Some(&due), &task.status, today) {
        shared::warn(k, &format!("Overdue {due}"))
    } else if due == today && task.status != "done" {
        shared::status(k, &icons::ALERT_CIRCLE, "Due today", k.c.text_accent)
    } else {
        shared::faint(k, format!("Due {due}"))
    })
}

fn meta(k: &Kit, task: &TaskEntry, today: &str) -> El {
    let mut meta = row().w_full().items_center().gap(8.0);
    if let Some(badge) = due_badge(k, task, today) {
        meta = meta.child(badge);
    }
    meta.child(shared::faint(
        k,
        model::source_label(task.remote_provider.as_deref()),
    ))
}

fn copy(k: &Kit, task: &TaskEntry, today: &str) -> El {
    let title = text(task.title.clone())
        .font(k.ty.ui_medium)
        .color(if task.status == "done" {
            k.c.text_muted
        } else {
            k.c.text_base
        })
        .wrap();
    let mut copy = col().grow(1.0).min_w(0.0).gap(2.0).child(title);
    if !task.notes.trim().is_empty() {
        copy = copy.child(shared::small(k, task.notes.clone()));
    }
    copy.child(meta(k, task, today))
}

/// Edit, then delete with its second press.
fn actions(k: &Kit, task: &TaskEntry, confirm: Option<&str>) -> Vec<El> {
    let id = task.id.clone();
    if confirm == Some(task.id.as_str()) {
        let delete = id.clone();
        return vec![
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut App| {
                    s.ui.tasks.confirm_delete = None;
                    s.session.delete_task(delete.clone());
                })
                .build(k)
                .key(format!("confirm-{id}")),
            Button::new("Keep")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.tasks.confirm_delete = None)
                .build(k)
                .key(format!("keep-{id}")),
        ];
    }
    let entry = task.clone();
    let ask = id.clone();
    vec![
        IconButton::new(&icons::EDIT)
            .label(format!("Edit {}", task.title))
            .on_press(move |s: &mut App| s.ui.tasks.editing = Some(Draft::from_entry(&entry)))
            .build(k)
            .key(format!("edit-{id}")),
        IconButton::new(&icons::TRASH)
            .label(format!("Delete {}", task.title))
            .on_press(move |s: &mut App| s.ui.tasks.confirm_delete = Some(ask.clone()))
            .build(k)
            .key(format!("delete-{id}")),
    ]
}

/// One task as a row: its status button, its text, its actions.
pub(super) fn task_row(
    k: &Kit,
    task: &TaskEntry,
    today: &str,
    confirm: Option<&str>,
    scope: &str,
) -> El {
    let id = task.id.clone();
    let status = task.status.clone();
    let mut cycle = Button::new(model::status_label(&task.status))
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut App| s.session.cycle_task_status(id.clone(), &status));
    if task.status == "done" {
        cycle = cycle.leading(rune::icon(&icons::CHECK, 14.0));
    }
    col()
        .key(format!("{scope}-{}", task.id))
        .w_full()
        .child(
            row()
                .w_full()
                .items_start()
                .gap(8.0)
                .py(8.0)
                .child(
                    el().w(88.0).child(
                        cycle
                            .build(k)
                            .help("Change status")
                            .key(format!("cycle-{}", task.id)),
                    ),
                )
                .child(copy(k, task, today))
                .children(actions(k, task, confirm)),
        )
        .child(shared::divider(k))
}

fn visible(s: &App, today: &str, status: TaskStatusFilter) -> Vec<TaskEntry> {
    let state = &s.ui.tasks;
    s.session
        .state
        .tasks
        .iter()
        .filter(|t| {
            model::task_matches_filter(t, &state.query.text, status, state.due_filter, today)
        })
        .cloned()
        .collect()
}

fn no_match(k: &Kit) -> El {
    widgets::empty(
        k,
        &icons::SEARCH,
        "No tasks match",
        "Try a different search, status or due date filter.",
        Some(shared::button(k, "Clear filters", |s| {
            s.ui.tasks.clear_filters()
        })),
    )
}

pub(super) fn todo(s: &App, k: &Kit, today: &str) -> Vec<El> {
    let state = &s.ui.tasks;
    if s.session.state.tasks.is_empty() {
        return vec![widgets::empty(
            k,
            &icons::LIST,
            "No tasks yet",
            "Add your first task above, or choose a sync provider to import the ones you already have.",
            None,
        )];
    }
    let tasks = visible(s, today, state.status_filter);
    if tasks.is_empty() {
        return vec![no_match(k)];
    }
    let groups = model::group_todo_tasks(&tasks, today);
    let confirm = state.confirm_delete.as_deref();
    let rows = |list: &[TaskEntry]| -> Vec<El> {
        list.iter()
            .map(|t| task_row(k, t, today, confirm, "task"))
            .collect()
    };
    let mut blocks = Vec::new();
    for (title, list) in [
        ("Overdue and due today", &groups.overdue_or_today),
        ("Upcoming", &groups.upcoming),
        ("No date", &groups.anytime),
    ] {
        if !list.is_empty() {
            blocks.push(shared::section(
                k,
                title,
                Some(list.len()),
                vec![],
                vec![col().w_full().children(rows(list))],
            ));
        }
    }
    if !groups.completed.is_empty() {
        let open = state.done_open || state.status_filter == TaskStatusFilter::Done;
        let mut done = Collapsible::new(format!("Completed ({})", groups.completed.len()), open)
            .key("completed")
            .ghost()
            .on_toggle(|s: &mut App| s.ui.tasks.done_open = !s.ui.tasks.done_open);
        if open {
            done = done.child(col().w_full().children(rows(&groups.completed)));
        }
        blocks.push(done.build(k));
    }
    blocks
}

fn board_card(k: &Kit, task: &TaskEntry, today: &str, confirm: Option<&str>) -> El {
    let mut buttons = row().w_full().items_center().gap(4.0);
    for (target, glyph, side) in [
        (
            model::left_status(&task.status),
            &icons::CHEVRON_LEFT,
            "left",
        ),
        (
            model::right_status(&task.status),
            &icons::CHEVRON_RIGHT,
            "right",
        ),
    ] {
        let Some(target) = target else { continue };
        let id = task.id.clone();
        buttons = buttons.child(
            IconButton::new(glyph)
                .label(format!("Move to {}", model::column_heading(target)))
                .on_press(move |s: &mut App| move_to(s, &id, target))
                .build(k)
                .help(format!("Move to {}", model::column_heading(target)))
                .key(format!("{side}-{}", task.id)),
        );
    }
    buttons = buttons
        .child(el().grow(1.0))
        .children(actions(k, task, confirm));
    col()
        .key(format!("card-{}", task.id))
        .w_full()
        .gap(6.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .drag_payload(DraggedTask(task.id.clone()))
        .child(copy(k, task, today))
        .child(buttons)
}

pub(super) fn board(s: &App, k: &Kit, today: &str) -> El {
    if s.session.state.tasks.is_empty() {
        return widgets::empty(
            k,
            &icons::GRID,
            "The board is empty",
            "Create a task to organize work across To do, Doing and Done.",
            Some(shared::button(k, "Add a task", |s| {
                s.ui.tasks.composer_open = true;
            })),
        );
    }
    let tasks = visible(s, today, TaskStatusFilter::All);
    if tasks.is_empty() {
        return no_match(k);
    }
    let confirm = s.ui.tasks.confirm_delete.as_deref();
    let mut columns = row().w_full().items_start().gap(12.0);
    for status in ["todo", "doing", "done"] {
        let cards: Vec<El> = tasks
            .iter()
            .filter(|t| t.status == status)
            .map(|t| board_card(k, t, today, confirm))
            .collect();
        let heading = model::column_heading(status);
        let mut column = col()
            .key(format!("column-{status}"))
            .label(format!("{heading} column"))
            .grow(1.0)
            .min_w(0.0)
            .min_h(160.0)
            .gap(8.0)
            .padding(4.0)
            .radius(k.radius.md)
            .on_payload_drop_as(move |s: &mut App, task: &DraggedTask, _, _| {
                move_to(s, &task.0, status)
            })
            .child(shared::head(k, heading, Some(cards.len()), vec![]))
            .child(shared::divider(k));
        if cards.is_empty() {
            column = column.child(shared::small(
                k,
                format!("No {} tasks. Drag one here.", heading.to_ascii_lowercase()),
            ));
        }
        columns = columns.child(column.children(cards));
    }
    columns
}
