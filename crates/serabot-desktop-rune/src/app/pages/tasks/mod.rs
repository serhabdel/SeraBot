//! Tasks: a list, a board and a calendar over the member's tasks, sync with
//! Google or Microsoft, and editing.

mod calendar;
mod list;
pub mod model;

use rune::{Cx, El, TextEdit, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Dialog, Kit, Menu, MenuItem, MenuState, SegmentedControl, Skeleton,
    TextArea, TextInput,
};
use serabot_desktop::session::Section;
use serabot_desktop::{TaskEntry, TaskUpdate};

pub use model::{TaskDueFilter, TaskStatusFilter, TaskView};

use super::workflows::shared;
use crate::app::{App, Scene, icons, widgets};

/// A task open in the editor.
pub struct Draft {
    pub id: String,
    pub title: TextEdit,
    pub notes: TextEdit,
    pub status: String,
    pub due: TextEdit,
    pub error: Option<String>,
}

impl Draft {
    pub fn from_entry(task: &TaskEntry) -> Self {
        Self {
            id: task.id.clone(),
            title: TextEdit::new(task.title.clone()),
            notes: TextEdit::new(task.notes.clone()),
            status: task.status.clone(),
            due: TextEdit::new(
                task.due
                    .as_deref()
                    .map(model::format_due_date)
                    .unwrap_or_default(),
            ),
            error: None,
        }
    }
}

#[derive(Default)]
pub struct State {
    pub view: TaskView,
    pub composer_open: bool,
    pub title: TextEdit,
    pub due: TextEdit,
    pub due_error: Option<String>,
    pub query: TextEdit,
    pub status_filter: TaskStatusFilter,
    pub due_filter: TaskDueFilter,
    pub month_offset: i64,
    /// Empty means today.
    pub selected_day: String,
    pub editing: Option<Draft>,
    /// The task whose delete is waiting for a second press.
    pub confirm_delete: Option<String>,
    pub sync_menu: MenuState,
    pub done_open: bool,
}

impl State {
    pub fn selected_day(&self) -> String {
        if self.selected_day.is_empty() {
            model::today_iso()
        } else {
            self.selected_day.clone()
        }
    }

    fn filtered(&self) -> bool {
        !self.query.text.trim().is_empty()
            || self.status_filter != TaskStatusFilter::All
            || self.due_filter != TaskDueFilter::All
    }

    fn clear_filters(&mut self) {
        self.query.clear();
        self.status_filter = TaskStatusFilter::All;
        self.due_filter = TaskDueFilter::All;
    }
}

fn load_calendar(s: &mut App) {
    let (_, _, from, to) = model::month_range(s.ui.tasks.month_offset);
    s.session.load_task_calendar(from, to);
}

fn load(s: &mut App) {
    s.session.load_tasks();
    s.session.load_task_prefs();
    load_calendar(s);
}

fn set_view(s: &mut App, view: TaskView) {
    s.ui.tasks.view = view;
    s.ui.tasks.confirm_delete = None;
    load_calendar(s);
}

fn move_month(s: &mut App, offset: i64) {
    s.ui.tasks.month_offset = offset;
    load_calendar(s);
}

fn submit(s: &mut App) {
    let title = s.ui.tasks.title.text.trim().to_owned();
    let due = s.ui.tasks.due.text.trim().to_owned();
    if title.is_empty() {
        return;
    }
    if !model::is_valid_due_input(&due) {
        s.ui.tasks.due_error = Some("Use YYYY-MM-DD for the due date.".into());
        return;
    }
    s.ui.tasks.due_error = None;
    s.session.add_task(title, (!due.is_empty()).then_some(due));
    s.ui.tasks.title.clear();
    s.ui.tasks.due.clear();
}

fn save_draft(s: &mut App) {
    let Some(draft) = s.ui.tasks.editing.as_mut() else {
        return;
    };
    let title = draft.title.text.trim().to_owned();
    if title.is_empty() {
        draft.error = Some("Enter a title.".into());
        return;
    }
    let due = draft.due.text.trim().to_owned();
    if !model::is_valid_due_input(&due) {
        draft.error = Some("Use YYYY-MM-DD for the due date.".into());
        return;
    }
    let update = TaskUpdate {
        title: Some(title),
        notes: Some(draft.notes.text.clone()),
        status: Some(draft.status.clone()),
        due: Some((!due.is_empty()).then_some(due)),
    };
    let id = draft.id.clone();
    s.session.update_task(id, update);
    s.ui.tasks.editing = None;
}

pub(super) fn move_to(s: &mut App, id: &str, status: &str) {
    let changes = s
        .session
        .state
        .tasks
        .iter()
        .any(|t| t.id == id && t.status != status);
    if changes {
        s.session.update_task(
            id.to_owned(),
            TaskUpdate {
                status: Some(status.to_owned()),
                ..Default::default()
            },
        );
    }
}

const SYNC_PROVIDERS: [(&str, &str); 5] = [
    ("none", "No sync"),
    ("google_tasks", "Google Tasks"),
    ("microsoft_todo", "Microsoft To Do"),
    ("google_calendar", "Google Calendar"),
    ("outlook_calendar", "Outlook Calendar"),
];

pub(super) struct Sync {
    pub provider: String,
    pub google: bool,
    pub microsoft: bool,
}

impl Sync {
    fn read(s: &App) -> Self {
        let state = &s.session.state;
        let signed = |key: &str| {
            state
                .task_sync
                .as_ref()
                .and_then(|status| status.signed_in.get(key))
                .copied()
                .unwrap_or(false)
        };
        Self {
            provider: state
                .task_sync
                .as_ref()
                .map(|status| status.prefs.sync_provider.clone())
                .or_else(|| state.task_prefs.as_ref().map(|p| p.sync_provider.clone()))
                .unwrap_or_else(|| "none".into()),
            google: signed("tasks_google"),
            microsoft: signed("tasks_microsoft"),
        }
    }

    pub fn needs_sign_in(&self) -> bool {
        matches!(self.provider.as_str(), "google_tasks" | "google_calendar") && !self.google
            || matches!(
                self.provider.as_str(),
                "microsoft_todo" | "outlook_calendar"
            ) && !self.microsoft
    }

    pub fn label(&self) -> &'static str {
        SYNC_PROVIDERS
            .iter()
            .find(|(value, _)| *value == self.provider)
            .map_or("Synced", |(_, label)| label)
    }
}

pub fn view(s: &App, k: &Kit, _cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let state = &s.ui.tasks;
    let tasks = &s.session.state.tasks;
    let today = model::today_iso();
    let sync = Sync::read(s);
    let loading = !s.session.state.tasks_loaded && tasks.is_empty();
    let composer =
        state.view != TaskView::Calendar && (state.composer_open || tasks.is_empty()) && !loading;

    let views = [TaskView::Todo, TaskView::Calendar, TaskView::Kanban];
    let labels = views.map(TaskView::label);
    let actions = row()
        .items_center()
        .gap(8.0)
        .child(shared::hook("tasks-mount".into(), load))
        .child(
            SegmentedControl::new(&labels, views.iter().position(|v| *v == state.view))
                .key("task-view")
                .label("Task view")
                .fit()
                .on_pick(move |s: &mut App, i, _| set_view(s, views[i]))
                .build(k),
        )
        .child(
            Button::new("New task")
                .variant(if composer {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Submit
                })
                .on_press(|s: &mut App| {
                    if s.ui.tasks.view == TaskView::Calendar {
                        set_view(s, TaskView::Todo);
                    }
                    s.ui.tasks.composer_open = true;
                })
                .build(k),
        );

    let mut menus = Vec::new();
    let mut blocks = Vec::new();
    if loading {
        blocks.push(
            col()
                .w_full()
                .gap(12.0)
                .label("Loading tasks")
                .role("status")
                .child(Skeleton::new().height(20.0).width(320.0).build(k))
                .child(Skeleton::new().lines(5).build(k)),
        );
    } else {
        blocks.push(summary(k, s, &today));
        blocks.push(sync_bar(s, k, &sync, &mut menus));
        if sync.needs_sign_in() {
            let family = if sync.provider.starts_with("google") {
                "Google"
            } else {
                "Microsoft"
            };
            blocks.push(shared::notice(
                k,
                &format!(
                    "Sign in with {family} in Integrations to sync {}.",
                    sync.label()
                ),
                Some(shared::button(k, "Open Integrations", |s| {
                    s.session.open_section(Section::Integrations)
                })),
            ));
        }
        if composer {
            blocks.push(composer_block(s, k));
        }
        if state.view != TaskView::Calendar && !tasks.is_empty() {
            blocks.push(toolbar(s, k));
        }
        match state.view {
            TaskView::Todo => blocks.extend(list::todo(s, k, &today)),
            TaskView::Kanban => blocks.push(list::board(s, k, &today)),
            TaskView::Calendar => blocks.extend(calendar::view(s, k, &today, &sync)),
        }
    }

    if let Some(draft) = &state.editing {
        editor(k, draft, layer);
    }
    layer.extend(menus);
    widgets::page_with(
        k,
        "Tasks",
        "Plan your day, move work across the board and check your calendar.",
        Some(actions),
        blocks,
    )
}

fn summary(k: &Kit, s: &App, today: &str) -> El {
    let stats = model::compute_stats(&s.session.state.tasks, &s.session.state.task_events, today);
    let mut line = vec![
        format!("{} tasks", stats.total),
        format!("{} open", stats.open),
        format!("{} in progress", stats.doing),
    ];
    if stats.overdue > 0 {
        line.push(format!("{} overdue", stats.overdue));
    }
    line.push(format!("{} due today", stats.due_today));
    line.push(format!("{} done ({}%)", stats.done, stats.completion_pct()));
    line.push(format!("{} upcoming events", stats.upcoming_events));
    let mut block = col()
        .w_full()
        .gap(6.0)
        .child(shared::small(k, line.join(" · ")));
    if stats.total > 0 {
        block = block.child(
            rune_kit::Progress::new(Some(stats.completion_pct() as f32 / 100.0))
                .height(4.0)
                .label(format!("{} of {} tasks finished", stats.done, stats.total))
                .build(k),
        );
    }
    block
}

fn sync_bar(s: &App, k: &Kit, sync: &Sync, menus: &mut Vec<El>) -> El {
    let trigger = Button::new(format!("Sync: {}", sync.label()))
        .variant(ButtonVariant::Ghost)
        .trailing(rune::icon(&icons::CHEVRON_DOWN, 14.0))
        .build(k)
        .key("sync-provider");
    let mut menu = Menu::new("sync-menu")
        .trigger(trigger)
        .open_state(&s.ui.tasks.sync_menu, |a: &mut App| {
            &mut a.ui.tasks.sync_menu
        });
    for (value, label) in SYNC_PROVIDERS {
        menu = menu.item(
            MenuItem::new(label)
                .radio(sync.provider == value)
                .on_select(move |s: &mut App| s.session.set_task_sync_provider(value.to_owned())),
        );
    }
    let trigger = menu.build(k, menus);
    let health = if sync.provider == "none" {
        shared::status(k, &icons::LOCK, "Local only", k.c.text_muted)
    } else if sync.needs_sign_in() {
        shared::warn(k, "Needs sign-in")
    } else {
        shared::status(k, &icons::CHECK, "Connected", k.c.success.fg)
    };
    let mut bar = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(trigger)
        .child(health)
        .child(
            Button::new("Sync now")
                .variant(ButtonVariant::Ghost)
                .disabled(sync.provider == "none" || sync.needs_sign_in())
                .on_press(|s: &mut App| {
                    s.session.run_task_sync();
                    load_calendar(s);
                })
                .build(k),
        )
        .child(col().grow(1.0).min_w(0.0));
    if s.ui.tasks.view != TaskView::Calendar
        && (!s.session.state.tasks.is_empty() || !s.ui.tasks.query.text.is_empty())
    {
        bar = bar.child(
            TextInput::new(&s.ui.tasks.query)
                .placeholder("Search tasks")
                .label("Search tasks")
                .width(Some(220.0))
                .on_edit(|s: &mut App| &mut s.ui.tasks.query)
                .build(k)
                .key("task-search"),
        );
    }
    bar
}

fn composer_block(s: &App, k: &Kit) -> El {
    let state = &s.ui.tasks;
    let today = model::today_iso();
    let ready = !state.title.text.trim().is_empty();
    let chip = |label: &str, days: i64| {
        let date = model::offset_iso(&today, days);
        let on = state.due.text == date;
        Button::new(label)
            .variant(if on {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Ghost
            })
            .on_press(move |s: &mut App| {
                s.ui.tasks.due_error = None;
                s.ui.tasks.due = TextEdit::new(date.clone());
            })
            .build(k)
            .a11y_selected(on)
            .key(format!("chip-{days}"))
    };
    let mut chips = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(shared::faint(k, "Due"))
        .child(chip("Today", 0))
        .child(chip("Tomorrow", 1))
        .child(chip("Next week", 7));
    if !state.due.text.is_empty() {
        chips = chips.child(shared::ghost(k, "Clear date", |s| s.ui.tasks.due.clear()));
    }
    if !s.session.state.tasks.is_empty() {
        chips = chips
            .child(col().grow(1.0).min_w(0.0))
            .child(shared::ghost(k, "Close", |s| {
                s.ui.tasks.composer_open = false;
            }));
    }
    let mut block = col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(&state.title)
                            .placeholder("What needs to get done?")
                            .label("New task title")
                            .width(None)
                            .on_edit(|s: &mut App| &mut s.ui.tasks.title)
                            .on_submit(|s: &mut App, _| submit(s))
                            .build(k)
                            .key("new-title"),
                    ),
                )
                .child(
                    TextInput::new(&state.due)
                        .placeholder("YYYY-MM-DD")
                        .label("Due date, optional")
                        .width(Some(140.0))
                        .on_edit(|s: &mut App| &mut s.ui.tasks.due)
                        .on_submit(|s: &mut App, _| submit(s))
                        .build(k)
                        .key("new-due"),
                )
                .child(
                    Button::new("Add task")
                        .variant(ButtonVariant::Submit)
                        .disabled(!ready)
                        .on_press(submit)
                        .build(k),
                ),
        )
        .child(chips);
    if let Some(error) = &state.due_error {
        block = block.child(shared::error_line(k, error));
    }
    block.child(shared::divider(k))
}

fn toolbar(s: &App, k: &Kit) -> El {
    let state = &s.ui.tasks;
    let mut bar = row().w_full().flex_wrap().items_center().gap(8.0);
    if state.view == TaskView::Todo {
        let filters = [
            TaskStatusFilter::All,
            TaskStatusFilter::Todo,
            TaskStatusFilter::Doing,
            TaskStatusFilter::Done,
        ];
        let labels = filters.map(TaskStatusFilter::label);
        bar = bar.child(
            SegmentedControl::new(
                &labels,
                filters.iter().position(|f| *f == state.status_filter),
            )
            .key("status-filter")
            .label("Status filter")
            .fit()
            .on_pick(move |s: &mut App, i, _| s.ui.tasks.status_filter = filters[i])
            .build(k),
        );
    }
    let dues = [
        TaskDueFilter::All,
        TaskDueFilter::Overdue,
        TaskDueFilter::Today,
        TaskDueFilter::Upcoming,
        TaskDueFilter::Anytime,
    ];
    let labels = dues.map(TaskDueFilter::label);
    bar = bar.child(
        SegmentedControl::new(&labels, dues.iter().position(|f| *f == state.due_filter))
            .key("due-filter")
            .label("Due date filter")
            .fit()
            .on_pick(move |s: &mut App, i, _| s.ui.tasks.due_filter = dues[i])
            .build(k),
    );
    if state.filtered() {
        bar = bar.child(shared::ghost(k, "Reset filters", |s| {
            s.ui.tasks.clear_filters()
        }));
    }
    bar
}

fn editor(k: &Kit, draft: &Draft, layer: &mut Vec<El>) {
    let field = |label: &str, control: El| {
        col()
            .w_full()
            .gap(4.0)
            .child(
                text(label.to_owned())
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(control)
    };
    let statuses = ["todo", "doing", "done"];
    let mut body = col()
        .w_full()
        .gap(12.0)
        .px(16.0)
        .py(8.0)
        .child(field(
            "Title",
            TextInput::new(&draft.title)
                .label("Title")
                .width(None)
                .on_edit_opt(|s: &mut App| s.ui.tasks.editing.as_mut().map(|d| &mut d.title))
                .on_submit(|s: &mut App, _| save_draft(s))
                .build(k)
                .key("edit-title"),
        ))
        .child(field(
            "Status",
            SegmentedControl::new(
                &["To do", "Doing", "Done"],
                statuses.iter().position(|v| *v == draft.status),
            )
            .key("edit-status")
            .label("Status")
            .fit()
            .on_pick(move |s: &mut App, i, _| {
                if let Some(draft) = s.ui.tasks.editing.as_mut() {
                    draft.status = statuses[i].to_owned();
                }
            })
            .build(k),
        ))
        .child(field(
            "Due date",
            row()
                .items_center()
                .gap(8.0)
                .child(
                    TextInput::new(&draft.due)
                        .placeholder("YYYY-MM-DD")
                        .label("Due date")
                        .width(Some(160.0))
                        .on_edit_opt(|s: &mut App| s.ui.tasks.editing.as_mut().map(|d| &mut d.due))
                        .build(k)
                        .key("edit-due"),
                )
                .child(shared::ghost(k, "Clear date", |s| {
                    if let Some(draft) = s.ui.tasks.editing.as_mut() {
                        draft.due.clear();
                    }
                })),
        ))
        .child(field(
            "Notes",
            TextArea::new(&draft.notes)
                .label("Notes")
                .width(None)
                .auto_grow(3, 6)
                .on_edit_opt(|s: &mut App| s.ui.tasks.editing.as_mut().map(|d| &mut d.notes))
                .build(k)
                .key("edit-notes"),
        ));
    if let Some(error) = &draft.error {
        body = body.child(shared::error_line(k, error));
    }
    Dialog::new("task-editor", "Edit task")
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.ui.tasks.editing = None)
        .child(body.child(shared::footer(vec![
            shared::ghost(k, "Cancel", |s| s.ui.tasks.editing = None),
            Button::new("Save changes")
                .variant(ButtonVariant::Submit)
                .on_press(save_draft)
                .build(k),
        ])))
        .build(k, layer);
}

pub const SCENES: &[Scene] = &[
    ("tasks", |app| scenes::full(app)),
    ("tasks-empty", |app| scenes::empty(app)),
    ("tasks-loading", |app| {
        crate::app::shell::signed_in(app, Section::Tasks);
    }),
    ("tasks-board", |app| {
        scenes::full(app);
        app.ui.tasks.view = TaskView::Kanban;
    }),
    ("tasks-calendar", |app| {
        scenes::full(app);
        app.ui.tasks.view = TaskView::Calendar;
    }),
    ("tasks-editor", |app| {
        scenes::full(app);
        app.ui.tasks.editing = app.session.state.tasks.first().map(Draft::from_entry);
    }),
    ("tasks-signin", |app| {
        scenes::full(app);
        app.session.state.task_prefs = Some(serabot_desktop::TaskPrefs {
            sync_provider: "google_tasks".into(),
            updated_at: String::new(),
        });
        app.ui.tasks.composer_open = true;
    }),
];

pub(crate) mod scenes;
#[cfg(test)]
mod tests;
