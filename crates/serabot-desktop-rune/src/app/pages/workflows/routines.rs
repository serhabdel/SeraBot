//! Scheduled routines: run, pause, edit, delete, and the emergency freeze.

use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, IconButton, Kit, Menu, MenuItem, MenuState, TextArea,
    TextInput,
};
use serabot_desktop::CustomRoutineBody;
use serabot_desktop::workflows::{self, Routine, WorkflowStatus};

use super::{
    Confirm, Filter, Selected, TIMEZONE_PRESETS, avatar, create, no_match, remote, select, shared,
    status_pill,
};
use crate::app::{App, icons, widgets};

/// A routine open in the inline editor.
pub struct Draft {
    pub name: String,
    pub label: TextEdit,
    pub time: TextEdit,
    pub timezone: TextEdit,
    pub prompt: TextEdit,
    pub enabled: bool,
    pub error: Option<String>,
    pub tz_menu: MenuState,
}

fn find<'a>(s: &'a App, name: &str) -> Option<&'a Routine> {
    s.session
        .state
        .workflows
        .routines
        .iter()
        .find(|r| r.name == name)
}

pub(super) fn edit(s: &mut App, name: &str) {
    let Some(r) = find(s, name) else {
        return;
    };
    let draft = Draft {
        name: r.name.clone(),
        label: TextEdit::new(r.label.clone().unwrap_or_default()),
        time: TextEdit::new(r.time.clone().unwrap_or_default()),
        timezone: TextEdit::new(r.timezone.clone().unwrap_or_else(|| "UTC".into())),
        prompt: TextEdit::new(r.prompt.clone().unwrap_or_default()),
        enabled: r.enabled,
        error: None,
        tz_menu: MenuState::default(),
    };
    s.ui.workflows.remote.lock().save_error = None;
    s.ui.workflows.routine_draft = Some(draft);
}

fn save(s: &mut App) {
    let Some(draft) = s.ui.workflows.routine_draft.as_mut() else {
        return;
    };
    let name = draft.name.clone();
    let time = draft.time.text.trim().to_owned();
    let tz = draft.timezone.text.trim().to_owned();
    let label = draft.label.text.trim().to_owned();
    let prompt = draft.prompt.text.trim().to_owned();
    let enabled = draft.enabled;
    let custom = name.starts_with("custom_");
    let limit = if custom { 2000 } else { 240 };
    let problem = if !time.is_empty() && !workflows::is_valid_routine_time(&time) {
        Some("Enter a valid 24-hour time (HH:MM).".to_owned())
    } else if !tz.is_empty() && !workflows::is_valid_timezone_name(&tz) {
        Some("Enter a valid IANA time zone with no spaces.".to_owned())
    } else if prompt.chars().count() > limit {
        Some(format!("The prompt must be {limit} characters or fewer."))
    } else {
        None
    };
    draft.error = problem;
    if draft.error.is_some() {
        return;
    }
    if !custom {
        s.session.update_routine(
            name,
            Some(enabled),
            (!time.is_empty()).then_some(time),
            (!tz.is_empty()).then_some(tz),
            (!label.is_empty()).then_some(label),
            (!prompt.is_empty()).then_some(prompt),
        );
        s.ui.workflows.routine_draft = None;
        return;
    }
    let Some(r) = find(s, &name) else {
        return;
    };
    let body = CustomRoutineBody {
        enabled: Some(enabled),
        kind: Some(r.kind.clone()),
        time: (r.kind != "interval" && !time.is_empty()).then_some(time),
        timezone: (!tz.is_empty()).then_some(tz),
        days: (r.kind == "weekly" && !r.days.is_empty()).then(|| r.days.clone()),
        interval_minutes: r.interval_minutes,
        label: Some(label),
        prompt: Some(prompt),
        bot: r.bot.clone(),
    };
    let creds = s.session.credentials.clone();
    s.ui.workflows.remote.save_routine(creds, name, body);
}

fn visible(s: &App) -> Vec<&Routine> {
    let state = &s.ui.workflows;
    let snapshot = &s.session.state.workflows;
    snapshot
        .routines
        .iter()
        .filter(|r| {
            let mode = match state.filter {
                Filter::All => true,
                Filter::Active => r.enabled,
                Filter::Failing => {
                    workflows::routine_status(r, &snapshot.sources) == WorkflowStatus::Failed
                }
            };
            let title = workflows::routine_display_title(r);
            mode && workflows::matches_workflow_filter(
                &state.query.text,
                &[
                    &r.name,
                    r.timezone.as_deref().unwrap_or(""),
                    r.label.as_deref().unwrap_or(""),
                    &title,
                ],
            )
        })
        .collect()
}

/// The routines list. `frozen` is `Some` where the freeze control belongs.
pub(super) fn section(
    s: &App,
    k: &Kit,
    selected: Option<&Selected>,
    frozen: Option<bool>,
    data: &remote::Data,
    menus: &mut Vec<El>,
) -> El {
    let snapshot = &s.session.state.workflows;
    let shown = visible(s);
    let mut actions = Vec::new();
    if let Some(frozen) = frozen.filter(|_| snapshot.routines_supported) {
        actions.push(
            shared::ghost(
                k,
                if frozen {
                    "Resume automation"
                } else {
                    "Freeze all"
                },
                move |s| s.ui.workflows.confirm_freeze = Some(!frozen),
            )
            .key("freeze-all"),
        );
    }
    if !create::free_slots(s).is_empty() || snapshot.routines_supported {
        actions.push(shared::ghost(k, "Add", |s| create::open(s, false)).key("add-routine"));
    }
    let body = if !snapshot.routines_supported {
        vec![widgets::empty(
            k,
            &icons::ALERT,
            "Routines unavailable",
            "This server does not offer routines yet. Update SeraBot to manage schedules.",
            None,
        )]
    } else if snapshot.routines.is_empty() {
        vec![widgets::empty(
            k,
            &icons::WORKFLOWS,
            "No routines scheduled yet",
            "Schedule a morning brief or a recurring watch digest to run by itself.",
            Some(shared::button(k, "Add a routine", |s| {
                create::open(s, false)
            })),
        )]
    } else if shown.is_empty() {
        vec![no_match(k, "routines")]
    } else {
        let rows: Vec<El> = shown
            .into_iter()
            .map(|r| routine_row(s, k, r, selected, data, menus))
            .collect();
        vec![col().w_full().children(rows)]
    };
    shared::section(
        k,
        "Scheduled routines",
        Some(visible(s).len()),
        actions,
        body,
    )
}

fn routine_row(
    s: &App,
    k: &Kit,
    r: &Routine,
    selected: Option<&Selected>,
    data: &remote::Data,
    menus: &mut Vec<El>,
) -> El {
    let state = &s.ui.workflows;
    let sources = &s.session.state.workflows.sources;
    let name = r.name.clone();
    let title = workflows::routine_display_title(r);
    let bot = workflows::routine_bot_id(r);
    let bot_name = s.session.bot_display_name(bot);
    let status = workflows::routine_status(r, sources);
    let draft = state.routine_draft.as_ref().filter(|d| d.name == r.name);
    let in_flow = selected == Some(&Selected::Routine(r.name.clone()));

    let mut block = col()
        .key(format!("routine-{}", r.name))
        .w_full()
        .gap(8.0)
        .py(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(avatar(k, s.session.bot_avatar(bot), &bot_name))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title.clone())
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base)
                                .wrap(),
                        )
                        .child(shared::small(
                            k,
                            format!(
                                "{bot_name} · {} · {}",
                                workflows::format_routine_schedule(r),
                                r.name
                            ),
                        )),
                )
                .child(status_pill(k, status)),
        );
    if let Some(reason) = r
        .paused_reason
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        let reset = name.clone();
        block = block.child(shared::notice(
            k,
            &format!("Paused after {} failures: {reason}", r.consecutive_failures),
            Some(
                shared::button(k, "Reset and resume", move |s| {
                    s.session
                        .save_workflow_routine(reset.clone(), Some(true), None, None);
                })
                .key(format!("reset-{}", r.name)),
            ),
        ));
    }
    if let Some(prompt) = r.prompt.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        block = block.child(shared::small(k, prompt.to_owned()));
    }
    block = block.child(shared::faint(
        k,
        format!(
            "Next run {} · last run {}",
            workflows::relative_time(&r.next_run_at, workflows::now_secs()),
            r.last_run_for.as_deref().unwrap_or("not yet"),
        ),
    ));

    let (run, toggle, open, flow) = (name.clone(), name.clone(), name.clone(), name.clone());
    let enabled = r.enabled;
    let editing = draft.is_some();
    let mut actions = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(
            Button::new("Run now")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut App| s.session.run_workflow_routine(run.clone()))
                .build(k)
                .key(format!("run-{}", r.name)),
        )
        .child(
            shared::ghost(k, if enabled { "Pause" } else { "Resume" }, move |s| {
                s.session
                    .save_workflow_routine(toggle.clone(), Some(!enabled), None, None);
            })
            .key(format!("toggle-{}", r.name)),
        )
        .child(
            shared::ghost(k, if editing { "Close" } else { "Edit" }, move |s| {
                if editing {
                    s.ui.workflows.routine_draft = None;
                } else {
                    edit(s, &open);
                }
            })
            .key(format!("edit-{}", r.name)),
        )
        .child(
            shared::ghost(k, "Show flow", move |s| {
                select(s, Selected::Routine(flow.clone()))
            })
            .a11y_selected(in_flow)
            .key(format!("flow-{}", r.name)),
        )
        .child(el().grow(1.0));
    if state.confirm == Some(Confirm::Routine(name.clone())) {
        let delete = name.clone();
        actions = actions
            .child(
                Button::new("Confirm delete")
                    .variant(ButtonVariant::Danger)
                    .on_press(move |s: &mut App| {
                        s.ui.workflows.confirm = None;
                        s.session.delete_workflow_routine(delete.clone());
                    })
                    .build(k)
                    .key(format!("confirm-{}", r.name)),
            )
            .child(
                shared::ghost(k, "Keep", |s| s.ui.workflows.confirm = None)
                    .key(format!("keep-{}", r.name)),
            );
    } else {
        let ask = name.clone();
        actions = actions.child(
            IconButton::new(&icons::TRASH)
                .label(format!("Delete {title}"))
                .on_press(move |s: &mut App| {
                    s.ui.workflows.confirm = Some(Confirm::Routine(ask.clone()));
                })
                .build(k)
                .key(format!("delete-{}", r.name)),
        );
    }
    block = block.child(actions);
    if let Some(draft) = draft {
        block = block.child(editor(k, r, draft, data, menus));
    }
    block.child(shared::divider(k))
}

pub(super) fn labelled(k: &Kit, label: &str, control: El, help: &str) -> El {
    let mut field = col()
        .w_full()
        .gap(4.0)
        .child(
            text(label.to_owned())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(control);
    if !help.is_empty() {
        field = field.child(shared::faint(k, help));
    }
    field
}

pub(super) fn half(field: El) -> El {
    col().grow(1.0).flex_basis(0.0).min_w(0.0).child(field)
}

fn editor(k: &Kit, r: &Routine, draft: &Draft, data: &remote::Data, menus: &mut Vec<El>) -> El {
    let custom = r.name.starts_with("custom_");
    let trigger = Button::new("Presets")
        .variant(ButtonVariant::Ghost)
        .trailing(rune::icon(&icons::CHEVRON_DOWN, 14.0))
        .build(k)
        .key("edit-tz-presets");
    let mut menu =
        Menu::new("edit-tz-menu")
            .trigger(trigger)
            .open_state(&draft.tz_menu, |a: &mut App| {
                // The menu only exists while the draft does.
                &mut a
                    .ui
                    .workflows
                    .routine_draft
                    .get_or_insert_with(Draft::blank)
                    .tz_menu
            });
    for tz in TIMEZONE_PRESETS {
        menu = menu.item(
            MenuItem::new(tz)
                .radio(draft.timezone.text == tz)
                .on_select(move |s: &mut App| {
                    if let Some(draft) = s.ui.workflows.routine_draft.as_mut() {
                        draft.timezone = TextEdit::new(tz);
                        draft.error = None;
                    }
                }),
        );
    }
    let trigger = menu.build(k, menus);
    let mut block = col()
        .w_full()
        .gap(12.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .child(
            text("Edit routine")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(
            row()
                .w_full()
                .items_start()
                .gap(12.0)
                .child(half(labelled(
                    k,
                    "Custom label",
                    TextInput::new(&draft.label)
                        .placeholder(r.name.clone())
                        .label("Custom label")
                        .width(None)
                        .on_edit_opt(|s: &mut App| {
                            s.ui.workflows.routine_draft.as_mut().map(|d| &mut d.label)
                        })
                        .build(k)
                        .key("edit-label"),
                    "Leave blank to use the slot name.",
                )))
                .child(half(labelled(
                    k,
                    "Time (HH:MM)",
                    TextInput::new(&draft.time)
                        .placeholder("08:00")
                        .label("Time")
                        .width(None)
                        .on_edit_opt(|s: &mut App| {
                            s.ui.workflows.routine_draft.as_mut().map(|d| &mut d.time)
                        })
                        .build(k)
                        .key("edit-time"),
                    "24-hour local schedule time.",
                ))),
        )
        .child(labelled(
            k,
            "IANA time zone",
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(&draft.timezone)
                            .placeholder("Europe/Paris")
                            .label("IANA time zone")
                            .width(None)
                            .on_edit_opt(|s: &mut App| {
                                s.ui.workflows
                                    .routine_draft
                                    .as_mut()
                                    .map(|d| &mut d.timezone)
                            })
                            .build(k)
                            .key("edit-tz"),
                    ),
                )
                .child(trigger),
            "",
        ))
        .child(labelled(
            k,
            "Instructions",
            TextArea::new(&draft.prompt)
                .placeholder("Optional instructions for this routine")
                .label("Instructions")
                .width(None)
                .auto_grow(3, 6)
                .on_edit_opt(|s: &mut App| {
                    s.ui.workflows.routine_draft.as_mut().map(|d| &mut d.prompt)
                })
                .build(k)
                .key("edit-prompt"),
            if custom {
                "Up to 2000 characters."
            } else {
                "Up to 240 characters."
            },
        ));
    if let Some(error) = draft.error.as_ref().or(data.save_error.as_ref()) {
        block = block.child(shared::error_line(k, error));
    }
    block.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                Checkbox::new(draft.enabled)
                    .label("Routine active")
                    .on_toggle(|s: &mut App| {
                        if let Some(d) = s.ui.workflows.routine_draft.as_mut() {
                            d.enabled = !d.enabled;
                        }
                    })
                    .build(k)
                    .key("edit-enabled"),
            )
            .child(el().grow(1.0))
            .child(shared::ghost(k, "Cancel", |s| {
                s.ui.workflows.routine_draft = None;
            }))
            .child(
                Button::new("Save changes")
                    .variant(ButtonVariant::Submit)
                    .disabled(data.busy > 0 && custom)
                    .on_press(save)
                    .build(k),
            ),
    )
}

impl Draft {
    fn blank() -> Self {
        Self {
            name: String::new(),
            label: TextEdit::default(),
            time: TextEdit::default(),
            timezone: TextEdit::default(),
            prompt: TextEdit::default(),
            enabled: false,
            error: None,
            tz_menu: MenuState::default(),
        }
    }
}
