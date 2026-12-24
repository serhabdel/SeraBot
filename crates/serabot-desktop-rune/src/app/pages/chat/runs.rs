//! Work beside the reply: the plan of this chat, background jobs, and runs handed to
//! other bots.

use rune::{El, col, row};
use rune_kit::{BadgeVariant, ButtonVariant, Kit, Spinner};
use serabot_desktop::chat_plan::{ChatPlan, ItemStatus};
use serabot_desktop::jobs::{self, JobItem, JobState};
use serabot_desktop::runs::{self, ChipKind, RunRow, TreeLine};
use serabot_desktop::{valid_id, workflows};

use super::helpers::{self, badge, button, line, para};
use super::live::disclosure;
use super::{room, room_mut, toggle_open};
use crate::app::{App, icons};

pub fn panels(s: &App, k: &Kit) -> Vec<El> {
    [plan(s, k), jobs_panel(s, k), runs_panel(s, k)]
        .into_iter()
        .flatten()
        .collect()
}

fn plan(s: &App, k: &Kit) -> Option<El> {
    let plan: &ChatPlan = s.session.state.plan.as_ref()?;
    let open = room(s).open.contains("plan");
    let title = format!(
        "Plan: {} ({})",
        helpers::preview(&plan.goal, 60),
        plan.progress()
    );
    let mut body = col()
        .key("plan")
        .w_full()
        .child(disclosure(k, &title, open, |s| toggle_open(s, "plan")));
    if open {
        let mut list = col()
            .w_full()
            .gap(4.0)
            .pl(8.0)
            .role("list")
            .label("Plan steps");
        for (index, item) in plan.items.iter().enumerate() {
            let (icon, ink, word) = match item.status {
                ItemStatus::Done => (&icons::CHECK, k.c.success.fg, "Done"),
                ItemStatus::Doing => (&icons::CHEVRON_RIGHT, k.c.text_accent, "In progress"),
                ItemStatus::Pending => (&icons::DOTS, k.c.text_faint, "Not started"),
            };
            list = list.child(
                row()
                    .key(format!("plan-{index}"))
                    .role("listitem")
                    .label(format!("{}, {word}", item.text))
                    .w_full()
                    .gap(8.0)
                    .child(rune::icon(icon, 14.0).color(ink))
                    .child(para(item.text.clone(), k.ty.ui, k.c.text_base).grow(1.0)),
            );
        }
        body = body.child(list);
    }
    Some(body)
}

fn jobs_panel(s: &App, k: &Kit) -> Option<El> {
    let state = &s.session.state;
    let items = jobs::build(
        state.task.as_ref(),
        &state.media_jobs,
        &state.runs.rows,
        &state.activity,
        &s.session.conversation,
        &state.jobs_reliability,
    );
    // One job is the reply itself, and the live card already shows it.
    let active = items.iter().filter(|item| item.is_active()).count();
    if items.is_empty() || (items.len() == 1 && state.task.is_some()) {
        return None;
    }
    let open = room(s).jobs_open.unwrap_or(active > 1);
    let mut body = col().key("jobs").w_full().child(disclosure(
        k,
        &helpers::plain(&jobs::headline(&items)),
        open,
        move |s| room_mut(s).jobs_open = Some(!open),
    ));
    if open {
        let mut list = col().w_full().pl(8.0).role("list").label("Ongoing work");
        for item in &items {
            list = list.child(job(s, k, item));
        }
        body = body.child(list);
    }
    Some(body)
}

fn job(s: &App, k: &Kit, item: &JobItem) -> El {
    let mark = match item.state {
        JobState::Running | JobState::Finishing => Spinner::new().size(14.0).build(k),
        JobState::Done => rune::icon(&icons::CHECK, 14.0).color(k.c.success.fg),
        JobState::Failed => rune::icon(&icons::ALERT, 14.0).color(k.c.danger.fg),
        JobState::Waiting => rune::icon(&icons::LOCK, 14.0).color(k.c.warning.fg),
        JobState::Queued => rune::icon(&icons::DOTS, 14.0).color(k.c.text_faint),
    };
    let key = format!("job-{}", item.id);
    let open = room(s).open.contains(&key);
    let mut head = row()
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .child(mark)
        .child(line(item.title.clone(), k.ty.ui, k.c.text_base).grow(1.0))
        .child(line(
            format!(
                "{} · {}",
                s.session.bot_display_name(&item.bot),
                item.state.label()
            ),
            k.ty.small,
            k.c.text_muted,
        ));
    if item.detail.is_some() {
        let toggle = key.clone();
        head = head.child(button(
            k,
            if open { "Less" } else { "Details" },
            ButtonVariant::Ghost,
            move |s| toggle_open(s, &toggle),
        ));
    }
    if let Some(conversation) = item.trace_conversation.clone() {
        head = head.child(button(k, "Open chat", ButtonVariant::Ghost, move |s| {
            s.session.open_conversation(conversation.clone());
        }));
    }
    let mut body = col().key(key).role("listitem").w_full().child(head);
    if open && let Some(detail) = &item.detail {
        body = body.child(
            para(helpers::plain(detail), k.ty.small, k.c.text_muted)
                .pl(22.0)
                .selectable(true),
        );
    }
    body
}

fn runs_panel(s: &App, k: &Kit) -> Option<El> {
    let board = &s.session.state.runs;
    let now = workflows::now_secs();
    let hold = runs::hold_badge(&board.holds, now);
    let lines = runs::tree(&board.rows, &s.session.runs_open);
    if lines.is_empty() && hold.is_none() {
        return None;
    }
    let (active, failed) = (
        runs::active_count(&board.rows),
        runs::needs_attention(&board.rows),
    );
    let mut title = "Runs".to_owned();
    let mut facts = Vec::new();
    if active > 0 {
        facts.push(format!("{active} running"));
    }
    if failed > 0 {
        facts.push(format!("{failed} to retry"));
    }
    if !facts.is_empty() {
        title = format!("Runs: {}", facts.join(", "));
    }
    // Open while there is something to do or watch; otherwise one line.
    let open = (active + failed > 0) != room(s).open.contains("runs");
    let mut body = col()
        .key("runs")
        .w_full()
        .child(disclosure(k, &title, open, |s| toggle_open(s, "runs")));
    if let Some(hold) = hold {
        body = body.child(
            row()
                .role("status")
                .help(hold.title.clone())
                .items_center()
                .gap(6.0)
                .pl(8.0)
                .min_h(28.0)
                .child(rune::icon(&icons::ALERT_CIRCLE, 14.0).color(k.c.warning.fg))
                .child(para(helpers::plain(&hold.label), k.ty.small, k.c.text_base)),
        );
    }
    if open {
        let mut list = col()
            .w_full()
            .pl(8.0)
            .role("list")
            .label("Runs handed to other bots");
        for entry in &lines {
            list = list.child(match entry {
                TreeLine::Group {
                    key,
                    label,
                    open,
                    depth,
                    ..
                } => {
                    let toggle = key.clone();
                    disclosure(k, label, *open, move |s| {
                        s.session.toggle_run_group(toggle.clone());
                    })
                    .key(format!("group-{key}"))
                    .pl(f32::from(*depth) * 16.0)
                }
                TreeLine::Run { row, depth } => run(s, k, row, *depth, now),
            });
        }
        body = body.child(list);
    }
    Some(body)
}

fn chip_variant(kind: ChipKind) -> BadgeVariant {
    match kind {
        ChipKind::Queued => BadgeVariant::Neutral,
        ChipKind::Running | ChipKind::Resumed => BadgeVariant::Accent,
        ChipKind::WaitingApproval | ChipKind::WaitingModel => BadgeVariant::Warning,
        ChipKind::FailedResumable | ChipKind::Failed => BadgeVariant::Danger,
        ChipKind::Completed => BadgeVariant::Success,
    }
}

fn run(s: &App, k: &Kit, run: &RunRow, depth: u8, now: i64) -> El {
    let name = s.session.bot_display_name(&run.bot);
    let kind = run.chip.kind();
    let chat = format!("dir:{}", run.bot);
    let mut who = row().grow(1.0).min_w(0.0).items_center().gap(8.0);
    who = who.child(if valid_id(&chat) {
        button(k, &name, ButtonVariant::Ghost, move |s| {
            s.session.open_conversation(chat.clone());
        })
        .help(format!("Open {name}'s chat"))
    } else {
        line(name.clone(), k.ty.ui, k.c.text_base)
    });
    who = who.child(badge(k, run.chip.label(), chip_variant(kind)));
    let mut head = row()
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .child(who);
    if run.can_stop() {
        let id = run.id.clone();
        head = head.child(
            button(k, "Stop", ButtonVariant::Neutral, move |s| {
                s.session.stop_run(id.clone());
            })
            .key(format!("stop-run-{}", run.id))
            .label(format!("Stop {name}")),
        );
    }
    if run.can_retry() {
        let id = run.id.clone();
        head = head.child(
            button(k, "Retry", ButtonVariant::Neutral, move |s| {
                s.session.retry_run(id.clone());
            })
            .key(format!("retry-run-{}", run.id))
            .label(format!("Retry {name}")),
        );
    }
    let mut facts = run.reasons.clone();
    if run.resume_count > 0 {
        facts.push(format!("resumed {} times", run.resume_count));
    }
    if kind == ChipKind::WaitingModel
        && let Some(until) = run.until.as_deref().and_then(workflows::epoch_secs)
    {
        facts.push(format!("back in {}", runs::countdown(until - now)));
    }
    facts.extend(run.route.clone());
    let mut body = col()
        .key(format!("run-{}", run.id))
        .role("listitem")
        .w_full()
        .pl(f32::from(depth.min(3)) * 16.0)
        .child(head);
    if !facts.is_empty() {
        body = body.child(para(
            helpers::plain(&facts.join(" · ")),
            k.ty.small,
            k.c.text_muted,
        ));
    }
    if let Some(note) = run.retry_blocked_note() {
        body = body.child(para(helpers::plain(note), k.ty.small, k.c.warning.fg));
    }
    body
}
