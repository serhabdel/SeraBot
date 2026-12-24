//! A month grid with the selected day beside it.

use rune::{El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, Kit};
use serabot_desktop::session::Section;
use serabot_desktop::{TaskEntry, TaskEvent};

use super::{Sync, TaskView, list, load_calendar, model, move_month, set_view};
use crate::app::pages::workflows::shared;
use crate::app::{App, icons};

const CELL: f32 = 68.0;

fn tasks_on<'a>(s: &'a App, day: &'a str) -> impl Iterator<Item = &'a TaskEntry> {
    s.session
        .state
        .tasks
        .iter()
        .filter(move |t| t.due.as_deref().is_some_and(|d| d.starts_with(day)))
}

fn events_on<'a>(s: &'a App, day: &'a str) -> impl Iterator<Item = &'a TaskEvent> {
    s.session
        .state
        .task_events
        .iter()
        .filter(move |e| e.start.starts_with(day))
}

pub(super) fn view(s: &App, k: &Kit, today: &str, sync: &Sync) -> Vec<El> {
    let connected = match (sync.google, sync.microsoft) {
        (true, true) => "Google and Outlook calendars connected",
        (true, false) => "Google Calendar connected",
        (false, true) => "Outlook Calendar connected",
        (false, false) => "No external calendar connected. Showing task due dates.",
    };
    let external = sync.google || sync.microsoft;
    let can_sync = sync.provider != "none" && !sync.needs_sign_in();
    let mut strip = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(if external {
            shared::status(k, &icons::CHECK, connected, k.c.success.fg)
        } else {
            shared::status(k, &icons::ALERT_CIRCLE, connected, k.c.text_muted)
        })
        .child(el().grow(1.0))
        .child(shared::ghost(k, "Sync calendars", move |s| {
            if can_sync {
                s.session.run_task_sync();
            }
            load_calendar(s);
        }));
    if !external {
        strip = strip.child(shared::ghost(k, "Open Integrations", |s| {
            s.session.open_section(Section::Integrations)
        }));
    }
    let mut blocks = vec![strip];
    for warning in &s.session.state.task_calendar_warnings {
        let mut message = format!(
            "{}: {}",
            model::event_provider_label(&warning.provider),
            warning.message
        );
        if !warning.hint.is_empty() {
            message.push(' ');
            message.push_str(&warning.hint);
        }
        blocks.push(shared::notice(
            k,
            &message,
            Some(shared::button(k, "Open Integrations", |s| {
                s.session.open_section(Section::Integrations)
            })),
        ));
    }
    blocks.push(
        row()
            .w_full()
            .items_start()
            .gap(16.0)
            .child(month(s, k, today))
            .child(inspector(s, k, today)),
    );
    blocks
}

fn month(s: &App, k: &Kit, today: &str) -> El {
    let offset = s.ui.tasks.month_offset;
    let (year, month, first, next) = model::month_range(offset);
    let first_day = model::day_number(&first);
    let days = model::day_number(&next) - first_day;
    let leading = model::weekday_mon0(first_day) as i64;
    let selected = s.ui.tasks.selected_day();

    let mut nav = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(
            IconButton::new(&icons::CHEVRON_LEFT)
                .label("Previous month")
                .on_press(move |s: &mut App| move_month(s, offset - 1))
                .build(k),
        )
        .child(
            text(format!("{} {year}", model::month_name(month)))
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        )
        .child(
            IconButton::new(&icons::CHEVRON_RIGHT)
                .label("Next month")
                .on_press(move |s: &mut App| move_month(s, offset + 1))
                .build(k),
        );
    if offset != 0 {
        nav = nav.child(shared::ghost(k, "This month", |s| move_month(s, 0)));
    }
    let mut header = row().w_full().gap(2.0);
    for name in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] {
        header = header.child(
            col()
                .grow(1.0)
                .flex_basis(0.0)
                .min_w(0.0)
                .items_center()
                .child(shared::faint(k, name)),
        );
    }
    let mut grid = col().w_full().gap(2.0).child(header);
    let cells = ((leading + days) as u64).div_ceil(7) * 7;
    let mut week = row().w_full().gap(2.0);
    for slot in 0..cells as i64 {
        let day = slot - leading + 1;
        let base = col().grow(1.0).flex_basis(0.0).min_w(0.0).h(CELL);
        let cell = if day < 1 || day > days {
            base
        } else {
            let iso = model::iso_date(first_day + day - 1);
            let is_today = iso == today;
            let is_selected = iso == selected;
            let titles: Vec<(bool, String)> = tasks_on(s, &iso)
                .map(|t| (true, t.title.clone()))
                .chain(events_on(s, &iso).map(|e| (false, e.title.clone())))
                .collect();
            let mut cell = base
                .key(format!("day-{iso}"))
                .role("button")
                .label(format!("{iso}, {} items", titles.len()))
                .a11y_selected(is_selected)
                .focusable(true)
                .gap(2.0)
                .padding(4.0)
                .radius(k.radius.sm)
                .fill(if is_selected {
                    k.c.layer_02
                } else {
                    k.c.layer_01
                })
                .border(
                    1.0,
                    if is_today {
                        k.c.text_accent
                    } else {
                        k.c.border_weak
                    },
                )
                .hover_fill(k.c.hover)
                .on_press({
                    let iso = iso.clone();
                    move |s: &mut App| s.ui.tasks.selected_day = iso.clone()
                })
                .child(
                    text(day.to_string())
                        .font(if is_today {
                            k.ty.small_medium
                        } else {
                            k.ty.small
                        })
                        .color(if is_today {
                            k.c.text_accent
                        } else {
                            k.c.text_muted
                        }),
                );
            let extra = titles.len().saturating_sub(2);
            for (is_task, title) in titles.into_iter().take(2) {
                cell = cell.child(
                    text(title)
                        .font(k.ty.small)
                        .color(if is_task {
                            k.c.text_base
                        } else {
                            k.c.text_accent
                        })
                        .truncate()
                        .w_full(),
                );
            }
            if extra > 0 {
                cell = cell.label(format!("{iso}, {} items", extra + 2));
            }
            cell
        };
        week = week.child(cell);
        if slot % 7 == 6 {
            grid = grid.child(week);
            week = row().w_full().gap(2.0);
        }
    }
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .child(nav)
        .child(grid)
        .child(shared::faint(
            k,
            "Task titles are in plain text, calendar events in violet.",
        ))
}

fn inspector(s: &App, k: &Kit, today: &str) -> El {
    let day = s.ui.tasks.selected_day();
    let tasks: Vec<&TaskEntry> = tasks_on(s, &day).collect();
    let events: Vec<&TaskEvent> = events_on(s, &day).collect();
    let add = day.clone();
    let mut panel = col()
        .key("day-panel")
        .label("Selected day")
        .w(260.0)
        .gap(8.0)
        .child(
            text(model::format_day_heading(&day, today))
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .wrap(),
        )
        .child(shared::faint(
            k,
            format!("{} tasks · {} events", tasks.len(), events.len()),
        ))
        .child(
            Button::new("Add task on this day")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut App| {
                    s.ui.tasks.due = rune::TextEdit::new(add.clone());
                    s.ui.tasks.due_error = None;
                    s.ui.tasks.composer_open = true;
                    set_view(s, TaskView::Todo);
                })
                .build(k),
        )
        .child(shared::divider(k));
    if tasks.is_empty() && events.is_empty() {
        panel = panel.child(shared::small(
            k,
            "Nothing scheduled. No tasks due or calendar events on this day.",
        ));
    }
    if !events.is_empty() {
        panel = panel.child(shared::faint(k, "Calendar events"));
        for event in events {
            panel = panel.child(
                col()
                    .key(format!("cal-event-{}", event.id))
                    .w_full()
                    .gap(2.0)
                    .child(
                        text(event.title.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .wrap(),
                    )
                    .child(shared::small(
                        k,
                        format!(
                            "{} · {}",
                            model::event_time(event),
                            model::event_provider_label(&event.provider)
                        ),
                    )),
            );
        }
    }
    if !tasks.is_empty() {
        panel = panel.child(shared::faint(k, "Tasks due"));
        let confirm = s.ui.tasks.confirm_delete.as_deref();
        for task in tasks {
            panel = panel.child(list::task_row(k, task, today, confirm, "cal-task"));
        }
    }
    panel
}
