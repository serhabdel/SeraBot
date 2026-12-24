//! Multi-step plans as a step timeline: check off, add, rename, open the chat.

use rune::{El, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Progress, TextInput};
use serabot_desktop::workflows::{self, ActiveWorkflow};

use super::{
    Filter, PlanDraft, Selected, avatar, no_match, open_chat, select, shared, status_pill,
};
use crate::app::{App, icons, widgets};

fn server_steps(plan: &ActiveWorkflow) -> Vec<(String, bool)> {
    plan.items
        .iter()
        .map(|s| (s.title.clone(), s.done))
        .collect()
}

/// The steps as shown: what was pressed here, until the server changes them.
fn steps(s: &App, plan: &ActiveWorkflow) -> Vec<(String, bool)> {
    let server = server_steps(plan);
    match s.ui.workflows.plan_drafts.get(&plan.conversation_id) {
        Some(draft) if draft.seen == server => draft.steps.clone(),
        _ => server,
    }
}

fn find<'a>(s: &'a App, id: &str) -> Option<&'a ActiveWorkflow> {
    s.session
        .state
        .workflows
        .active
        .iter()
        .find(|p| p.conversation_id == id)
}

fn write(s: &mut App, id: &str, change: impl FnOnce(&mut Vec<(String, bool)>)) {
    let Some(plan) = find(s, id) else {
        return;
    };
    let seen = server_steps(plan);
    let mut next = steps(s, plan);
    change(&mut next);
    s.ui.workflows.plan_drafts.insert(
        id.to_owned(),
        PlanDraft {
            seen,
            steps: next.clone(),
        },
    );
    s.session
        .update_active_workflow(id.to_owned(), None, Some(next));
}

pub(super) fn toggle(s: &mut App, id: &str, index: usize) {
    let known = find(s, id).is_some_and(|p| index < steps(s, p).len());
    if known {
        write(s, id, |list| list[index].1 = !list[index].1);
    }
}

fn add_step(s: &mut App) {
    let Some((id, edit)) = s.ui.workflows.step_add.as_ref() else {
        return;
    };
    let title = edit.text.trim().to_owned();
    let id = id.clone();
    if title.is_empty() {
        return;
    }
    write(s, &id, |list| list.push((title, false)));
    s.ui.workflows.step_add = None;
}

fn rename(s: &mut App) {
    let Some((id, edit)) = s.ui.workflows.goal_edit.as_ref() else {
        return;
    };
    let goal = edit.text.trim().to_owned();
    let id = id.clone();
    if goal.is_empty() {
        return;
    }
    s.ui.workflows.goal_edit = None;
    s.session.update_active_workflow(id, Some(goal), None);
}

pub(super) fn section(s: &App, k: &Kit, selected: Option<&Selected>) -> El {
    let state = &s.ui.workflows;
    let snapshot = &s.session.state.workflows;
    let label_of = |id: &str| {
        s.session
            .state
            .conversations
            .iter()
            .find(|c| c.id == id)
            .map(|c| s.session.conversation_label(c))
    };
    let shown: Vec<&ActiveWorkflow> = snapshot
        .active
        .iter()
        .filter(|p| {
            let mode = state.filter != Filter::Failing;
            let label = label_of(&p.conversation_id).unwrap_or_default();
            mode && workflows::matches_workflow_filter(
                &state.query.text,
                &[&p.goal, &p.conversation_id, &label],
            )
        })
        .collect();
    let count = shown.len();
    let body = if !snapshot.active_supported {
        vec![widgets::empty(
            k,
            &icons::ALERT,
            "Plans unavailable",
            "This server does not offer multi-step plans yet. Update SeraBot to track them.",
            None,
        )]
    } else if snapshot.active.is_empty() {
        vec![widgets::muted(
            k,
            "No active plans. When you ask a bot to handle a multi-step goal in Chat, its progress appears here.",
        )]
    } else if shown.is_empty() {
        vec![no_match(k, "plans")]
    } else {
        let rows: Vec<El> = shown
            .into_iter()
            .map(|p| {
                let label = workflows::plan_conversation_label(
                    label_of(&p.conversation_id).as_deref(),
                    &p.conversation_id,
                );
                plan_row(s, k, p, &label, selected)
            })
            .collect();
        vec![col().w_full().children(rows)]
    };
    shared::section(k, "Multi-step plans", Some(count), vec![], body)
}

fn plan_row(
    s: &App,
    k: &Kit,
    plan: &ActiveWorkflow,
    conversation: &str,
    selected: Option<&Selected>,
) -> El {
    let state = &s.ui.workflows;
    let id = plan.conversation_id.clone();
    let bot = s
        .session
        .conversation_bot(&id)
        .unwrap_or_else(|| "main".to_owned());
    let bot_name = s.session.bot_display_name(&bot);
    let list = steps(s, plan);
    let total = if list.is_empty() {
        plan.total
    } else {
        list.len()
    };
    let done = if list.is_empty() {
        plan.done
    } else {
        list.iter().filter(|(_, d)| *d).count()
    };
    let mut meta = format!("{bot_name} · {conversation}");
    if let Some(at) = plan.updated_at.as_deref() {
        meta.push_str(&format!(
            " · updated {}",
            workflows::relative_time(at, workflows::now_secs())
        ));
    }
    let renaming = state.goal_edit.as_ref().filter(|(c, _)| *c == id);
    let mut heading = col().grow(1.0).min_w(0.0).gap(2.0);
    heading = match renaming {
        Some((_, edit)) => heading.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(edit)
                            .label("Plan goal")
                            .width(None)
                            .on_edit_opt(|s: &mut App| {
                                s.ui.workflows.goal_edit.as_mut().map(|(_, e)| e)
                            })
                            .on_submit(|s: &mut App, _| rename(s))
                            .build(k)
                            .key("goal-input"),
                    ),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .disabled(edit.text.trim().is_empty())
                        .on_press(rename)
                        .build(k),
                ),
        ),
        None => heading.child(
            text(plan.goal.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .wrap(),
        ),
    };
    heading = heading.child(shared::small(k, meta));

    let mut block = col()
        .key(format!("plan-{id}"))
        .w_full()
        .gap(8.0)
        .py(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(avatar(k, s.session.bot_avatar(&bot), &bot_name))
                .child(heading)
                .child(shared::faint(k, workflows::plan_progress(done, total)))
                .child(status_pill(k, workflows::plan_status(plan))),
        )
        .child(
            Progress::new(Some(done.min(total) as f32 / total.max(1) as f32))
                .height(4.0)
                .label(format!("{done} of {total} steps done"))
                .build(k),
        );

    let first_pending = list.iter().position(|(_, d)| !*d);
    for (index, (title, is_done)) in list.iter().enumerate() {
        let badge = if *is_done {
            "Done"
        } else if first_pending == Some(index) {
            "Up next"
        } else {
            "Queued"
        };
        let marker = if *is_done {
            rune::icon(&icons::CHECK, 14.0).color(k.c.success.fg)
        } else {
            shared::faint(k, (index + 1).to_string())
        };
        let step_id = id.clone();
        block = block.child(
            row()
                .key(format!("step-{id}-{index}"))
                .role("checkbox")
                .label(format!("Step {}: {title}, {badge}", index + 1))
                .a11y_selected(*is_done)
                .focusable(true)
                .w_full()
                .items_center()
                .gap(10.0)
                .px(8.0)
                .py(8.0)
                .radius(k.radius.md)
                .hover_fill(k.c.hover)
                .on_press(move |s: &mut App| toggle(s, &step_id, index))
                .child(rune::el().w(20.0).center().child(marker))
                .child(
                    text(title.clone())
                        .font(k.ty.ui)
                        .color(if *is_done {
                            k.c.text_muted
                        } else {
                            k.c.text_base
                        })
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(shared::faint(k, badge)),
        );
    }

    if let Some((_, edit)) = state.step_add.as_ref().filter(|(c, _)| *c == id) {
        block = block.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(edit)
                            .placeholder("Add a step to this plan")
                            .label("New step title")
                            .width(None)
                            .autofocus()
                            .on_edit_opt(|s: &mut App| {
                                s.ui.workflows.step_add.as_mut().map(|(_, e)| e)
                            })
                            .on_submit(|s: &mut App, _| add_step(s))
                            .build(k)
                            .key("step-input"),
                    ),
                )
                .child(
                    Button::new("Add step")
                        .variant(ButtonVariant::Neutral)
                        .disabled(edit.text.trim().is_empty())
                        .on_press(add_step)
                        .build(k),
                )
                .child(shared::ghost(k, "Cancel", |s| {
                    s.ui.workflows.step_add = None
                })),
        );
    }

    let (flow, add, ren, chat) = (id.clone(), id.clone(), id.clone(), id.clone());
    let goal = plan.goal.clone();
    let is_renaming = renaming.is_some();
    block
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(
                    shared::ghost(k, "Add step", move |s| {
                        s.ui.workflows.step_add = Some((add.clone(), TextEdit::default()));
                    })
                    .key(format!("add-step-{id}")),
                )
                .child(
                    shared::ghost(
                        k,
                        if is_renaming {
                            "Cancel rename"
                        } else {
                            "Rename goal"
                        },
                        move |s| {
                            s.ui.workflows.goal_edit =
                                (!is_renaming).then(|| (ren.clone(), TextEdit::new(goal.clone())));
                        },
                    )
                    .key(format!("rename-{id}")),
                )
                .child(
                    shared::ghost(k, "Show flow", move |s| {
                        select(s, Selected::Plan(flow.clone()))
                    })
                    .a11y_selected(selected == Some(&Selected::Plan(id.clone())))
                    .key(format!("flow-{id}")),
                )
                .child(
                    shared::ghost(k, "Open in chat", move |s| open_chat(s, &chat))
                        .key(format!("chat-{id}")),
                ),
        )
        .child(shared::divider(k))
}
