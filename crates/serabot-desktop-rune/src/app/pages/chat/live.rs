//! What is happening now: the live card, the failed turn, and the steps of a turn.

use std::time::Instant;

use rune::{El, LiveRegion, col, row};
use rune_kit::{
    BadgeVariant, Button, ButtonVariant, Collapsible, ControlSize, IconButton, IconButtonVariant,
    Kit, Spinner,
};
use serabot_desktop::activity::{
    Activity, Step, StepAction, StepPhase, StepResult, format_duration, retry_another_way_message,
    safe_link_url, tool_heading,
};
use serabot_desktop::chat_failure::{self, FailedCard};
use serabot_desktop::route_chip::{self, FallbackOffer};
use serabot_desktop::route_editor::{reason_text, route_line};
use serabot_desktop::session::Section;
use serabot_desktop::turn_trace::{TimelineStepState, timeline_steps};
use serabot_desktop::{Role, RouteSwitch, TaskStatus, chat_cards, runs, workflows};

use super::approvals::decision_buttons;
use super::helpers::{self, badge, button, line, para};
use super::{room, room_mut, rows, toggle_open};
use crate::app::{App, icons};

/// What the live card says, from the most to the least urgent.
#[derive(Clone, Debug, PartialEq)]
pub enum Live {
    NeedsReview,
    Approval {
        label: String,
        id: String,
    },
    WaitingModel {
        line: String,
        reason: Option<String>,
    },
    Failover {
        from: String,
        to: String,
    },
    Delegating {
        to: String,
        count: usize,
    },
    Thinking {
        elapsed: Option<String>,
        heartbeat: Option<String>,
    },
    Tool {
        label: String,
        heading: Option<String>,
        position: String,
        elapsed: Option<String>,
    },
    Writing {
        steps: usize,
    },
}

pub struct Inputs<'a> {
    pub activity: &'a Activity,
    pub waiting_line: Option<String>,
    pub waiting_reason: Option<String>,
    pub failover: Option<(String, String)>,
    pub delegate: Option<(String, usize)>,
    pub needs_review: bool,
    pub streaming_reply: bool,
    pub now: Instant,
}

pub fn derive(inputs: Inputs<'_>) -> Live {
    let activity = inputs.activity;
    let now = inputs.now;
    if inputs.needs_review {
        return Live::NeedsReview;
    }
    if let Some(step) = activity.waiting() {
        return Live::Approval {
            label: step.label.clone(),
            id: step.approval_id.clone().unwrap_or_default(),
        };
    }
    if let Some(line) = inputs.waiting_line {
        return Live::WaitingModel {
            line,
            reason: inputs.waiting_reason,
        };
    }
    if let Some((from, to)) = inputs.failover {
        return Live::Failover { from, to };
    }
    if let Some((to, count)) = inputs.delegate {
        return Live::Delegating {
            to,
            count: count.max(1),
        };
    }
    let heartbeat = activity.heartbeat_label();
    if let Some(step) = activity.running_step() {
        let elapsed = step
            .elapsed_ms(now)
            .or_else(|| activity.elapsed_ms(now))
            .map(format_duration);
        if step.label.trim().eq_ignore_ascii_case("thinking") {
            return Live::Thinking { elapsed, heartbeat };
        }
        let total = activity.steps.len().saturating_add(activity.dropped);
        let index = activity
            .steps
            .iter()
            .position(|other| other.call_id == step.call_id)
            .map_or(1, |index| index + 1);
        return Live::Tool {
            label: step.label.clone(),
            heading: step
                .title
                .clone()
                .or_else(|| step.tool.as_deref().map(tool_heading)),
            position: if total > 1 {
                format!("Step {index} of {total}")
            } else {
                format!("Step {index}")
            },
            elapsed,
        };
    }
    if inputs.streaming_reply {
        return Live::Writing {
            steps: activity.steps.len().saturating_add(activity.dropped),
        };
    }
    Live::Thinking {
        elapsed: activity.elapsed_ms(now).map(format_duration),
        heartbeat,
    }
}

/// Whether something on screen counts seconds.
pub fn ticking(s: &App) -> bool {
    let state = &s.session.state;
    state.task.as_ref().is_some_and(|t| !t.status.terminal())
        || !state.approvals.is_empty()
        || !state.runs.holds.is_empty()
}

fn latest_switch(s: &App) -> Option<&RouteSwitch> {
    s.session
        .state
        .route_events
        .iter()
        .filter(|event| event.to_provider.as_deref().is_some_and(|p| !p.is_empty()))
        .max_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)))
}

/// The bot that answers in this chat.
pub fn active_bot(s: &App) -> Option<String> {
    s.session
        .conversation_bot(&s.session.conversation)
        .or_else(|| {
            s.session
                .state
                .listed_bots
                .iter()
                .find(|bot| bot.role == "orchestrator")
                .map(|bot| bot.id.clone())
        })
}

pub fn active_name(s: &App) -> String {
    active_bot(s).map_or_else(
        || "Assistant".to_owned(),
        |id| s.session.bot_display_name(&id),
    )
}

fn current(s: &App) -> Live {
    let state = &s.session.state;
    let options = s.session.route_options();
    let now_secs = workflows::now_secs();
    let switch = latest_switch(s);
    let failover = switch
        .filter(|event| {
            workflows::epoch_secs(&event.created_at)
                .is_some_and(|at| (0..=6).contains(&(now_secs - at)))
        })
        .map(|event| {
            let line =
                |provider: &Option<String>, account: &Option<String>, model: &Option<String>| {
                    route_line(
                        &options,
                        provider.as_deref().unwrap_or(""),
                        account.as_deref(),
                        model.as_deref().unwrap_or(""),
                        None,
                    )
                };
            (
                line(&event.from_provider, &event.from_account, &event.from_model),
                line(&event.to_provider, &event.to_account, &event.to_model),
            )
        });
    let conversation = &s.session.conversation;
    let own = conversation.strip_prefix("dir:").unwrap_or(conversation);
    let helpers: Vec<String> = runs::active_handoff_bots(&state.runs.rows)
        .into_iter()
        .filter(|bot| bot != own)
        .collect();
    derive(Inputs {
        activity: &state.activity,
        waiting_line: chat_cards::wait_banner(
            state.task.as_ref().map(|task| task.status),
            state.runs.waiting.as_ref(),
            now_secs,
        ),
        waiting_reason: switch.map(|event| reason_text(&event.reason).to_owned()),
        failover,
        delegate: helpers
            .first()
            .map(|bot| (s.session.bot_display_name(bot), helpers.len())),
        needs_review: s.session.needs_review_active(),
        streaming_reply: streaming_reply(s),
        now: Instant::now(),
    })
}

pub fn streaming_reply(s: &App) -> bool {
    s.session
        .state
        .messages
        .last()
        .is_some_and(|message| message.role != Role::User)
}

fn strip(_k: &Kit) -> El {
    row()
        .key("live-card")
        .role("status")
        .live_region(LiveRegion::Polite)
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .py(6.0)
}

pub fn card(s: &App, k: &Kit) -> El {
    let state = &s.session.state;
    let name = active_name(s);
    let running = state.task.as_ref().is_some_and(|t| !t.status.terminal());
    let spin = || Spinner::new().size(14.0).color(k.c.text_accent).build(k);
    let say = |value: String| line(value, k.ty.ui_medium, k.c.text_base);
    let note = |value: String| line(value, k.ty.small, k.c.text_muted);
    if state.stopping {
        return strip(k).child(spin()).child(say("Stopping…".into()));
    }
    if !running && !s.session.needs_review_active() {
        return strip(k).child(spin()).child(say("Sending…".into()));
    }
    match current(s) {
        Live::Thinking { elapsed, heartbeat } => {
            let mut card = strip(k)
                .child(spin())
                .child(say(format!("{name} is thinking…")));
            for value in elapsed.into_iter().chain(heartbeat) {
                card = card.child(note(value));
            }
            card
        }
        Live::Tool {
            label,
            heading,
            position,
            elapsed,
        } => {
            let mut card = strip(k)
                .child(spin())
                .child(say(format!("{name} is {label}")));
            for value in heading.into_iter().chain([position]).chain(elapsed) {
                card = card.child(note(value));
            }
            card
        }
        Live::Writing { steps } => {
            let mut card = strip(k)
                .child(spin())
                .child(say(format!("{name} is writing your reply…")));
            if steps > 0 {
                let plural = if steps == 1 { "" } else { "s" };
                card = card.child(note(format!("Drafting from {steps} step{plural}")));
            }
            card
        }
        Live::Delegating { to, count } => {
            let mut words = format!("{name} handed off to {to}");
            if count > 1 {
                words.push_str(&format!(" and {} more", count - 1));
            }
            strip(k)
                .child(spin())
                .child(say(words))
                .child(note("Progress is under Runs, below.".into()))
        }
        Live::Failover { from, to } => strip(k)
            .child(rune::icon(&icons::REFRESH, 16.0).color(k.c.warning.fg))
            .child(para(
                format!("{from} failed, so this reply continues on {to}."),
                k.ty.ui_medium,
                k.c.text_base,
            )),
        Live::WaitingModel {
            line: words,
            reason,
        } => {
            let mut card = strip(k)
                .child(rune::icon(&icons::HISTORY, 16.0).color(k.c.warning.fg))
                .child(para(helpers::plain(&words), k.ty.ui_medium, k.c.text_base));
            if let Some(reason) = reason {
                card = card.child(badge(k, reason, BadgeVariant::Warning));
            }
            card
        }
        Live::Approval { label, .. } => strip(k)
            .child(rune::icon(&icons::SHIELD, 16.0).color(k.c.warning.fg))
            .child(say("Waiting for your approval".into()))
            .child(note(label)),
        Live::NeedsReview => needs_review(s, k),
    }
}

/// The outcome of the last turn is unknown. Sending again could repeat an effect, so
/// that takes two presses.
fn needs_review(s: &App, k: &Kit) -> El {
    let confirming = room(s).confirm_resend;
    col()
        .key("live-card")
        .role("alert")
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(k.radius.lg)
        .fill(k.c.warning.bg)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(rune::icon(&icons::ALERT, 16.0).color(k.c.warning.fg))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(line("Needs your review", k.ty.ui_medium, k.c.text_base))
                        .child(para(
                            "Something may already have happened. Check the result before trying again.",
                            k.ty.ui,
                            k.c.text_base,
                        )),
                ),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(8.0)
                .child(button(k, "Mark reviewed", ButtonVariant::Submit, |s| {
                    room_mut(s).confirm_resend = false;
                    s.session.dismiss_needs_review();
                }))
                .child(button(
                    k,
                    if confirming { "Send it again anyway" } else { "Send again" },
                    if confirming { ButtonVariant::Danger } else { ButtonVariant::Neutral },
                    |s| {
                        let confirming = std::mem::replace(&mut room_mut(s).confirm_resend, true);
                        if confirming {
                            room_mut(s).confirm_resend = false;
                            s.session.retry_needs_review();
                        }
                    },
                )),
        )
}

/// The card for a failed turn, when there is something to do about it.
pub fn failed(s: &App, k: &Kit) -> Option<El> {
    let state = &s.session.state;
    let task = state
        .task
        .as_ref()
        .filter(|t| t.status == TaskStatus::Failed)?;
    if room(s).dismissed_turn.as_deref() == Some(task.id.as_str()) {
        return None;
    }
    let options = s.session.route_options();
    let chain = state.route_chain.as_deref();
    let offer = route_chip::fallback_offer(&options, chain, &state.draft)
        .filter(|offer| route_chip::offer_retry(Some(task.status), Some(offer)));
    let ask_main = state
        .listed_bots
        .iter()
        .any(|bot| bot.role == "orchestrator" && bot.enabled);
    let card = chat_failure::failed_card(
        &options,
        chain,
        &state.draft,
        &state.route_events,
        offer,
        ask_main,
    );
    let useful = card.fallback.is_some() || !card.alternatives.is_empty() || card.ask_main;
    useful.then(|| failed_view(s, k, &task.id, card))
}

fn retry_button(k: &Kit, offer: &FallbackOffer, variant: ButtonVariant, enabled: bool) -> El {
    let pick = offer.clone();
    Button::new(helpers::plain(&offer.label))
        .variant(variant)
        .disabled(!enabled)
        .on_press(move |s: &mut App| {
            room_mut(s).alternatives = false;
            s.session.retry_on_fallback(pick.clone());
        })
        .build(k)
        .max_w_full()
}

fn failed_view(s: &App, k: &Kit, task: &str, card: FailedCard) -> El {
    let state = &s.session.state;
    let can_act = state.connected && state.history_loaded && s.session.ready();
    let done = state.activity.done_count();
    let steps = format!("{done} step{} done", if done == 1 { "" } else { "s" });
    let when = match state.activity.completed_elapsed_ms(Instant::now()) {
        Some(ms) => format!("Failed after {} · {steps}", format_duration(ms)),
        None => steps,
    };
    let words = if card.fallback.is_some() {
        chat_failure::FAILED_TURN_WITH_FALLBACK
    } else {
        chat_failure::FAILED_TURN
    };
    let turn = task.to_owned();
    let mut copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(para(words, k.ty.ui_medium, k.c.text_base))
        .child(line(when, k.ty.small, k.c.text_muted));
    if !card.reasons.is_empty() {
        copy = copy.child(para(card.reasons.join(", "), k.ty.small, k.c.text_muted));
    }
    let head = row()
        .w_full()
        .gap(8.0)
        .child(rune::icon(&icons::ALERT, 16.0).color(k.c.danger.fg))
        .child(copy)
        .child(helpers::ghost_icon(k, &icons::X, "Dismiss", move |s| {
            room_mut(s).dismissed_turn = Some(turn.clone());
        }));
    let mut actions = row().w_full().flex_wrap().gap(8.0);
    if let Some(offer) = &card.fallback {
        actions = actions.child(retry_button(k, offer, ButtonVariant::Submit, can_act));
    }
    if card.ask_main {
        actions = actions.child(
            Button::new("Ask main")
                .variant(if card.fallback.is_some() {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Submit
                })
                .disabled(!can_act)
                .on_press(|s: &mut App| s.session.ask_main())
                .build(k),
        );
    }
    let picking = room(s).alternatives;
    if !card.alternatives.is_empty() {
        actions = actions.child(
            Button::new("Retry on another model")
                .variant(ButtonVariant::Ghost)
                .expanded(picking)
                .disabled(!can_act)
                .on_press(|s: &mut App| {
                    let room = room_mut(s);
                    room.alternatives = !room.alternatives;
                })
                .build(k),
        );
    }
    let mut body = col()
        .key("failed-turn")
        .role("alert")
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(k.radius.lg)
        .fill(k.c.danger.bg)
        .child(head)
        .child(actions);
    if picking && !card.alternatives.is_empty() {
        let mut list = row().w_full().flex_wrap().gap(8.0);
        for offer in &card.alternatives {
            list = list.child(retry_button(k, offer, ButtonVariant::Neutral, can_act));
        }
        body = body.child(list);
    }
    body
}

/// A one-line opener for something hidden by default.
pub fn disclosure(k: &Kit, title: &str, open: bool, toggle: impl Fn(&mut App) + 'static) -> El {
    Collapsible::new(title.to_owned(), open)
        .ghost()
        .control_size(ControlSize::Regular)
        .on_toggle(toggle)
        .build(k)
}

/// Raw text in a bounded, scrolling box.
pub fn code_box(k: &Kit, key: &str, value: &str) -> El {
    use rune_kit::ScrollBar as _;
    col()
        .key(key.to_owned())
        .w_full()
        .max_h(180.0)
        .scroll(rune::ScrollSpec::default())
        .scroll_bar(k)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .child(
            para(value.to_owned(), k.ty.mono, k.c.text_muted)
                .selectable(true)
                .padding(10.0),
        )
}

/// The steps of the turn in progress, while no reply carries them yet.
pub fn steps(s: &App, k: &Kit) -> El {
    let activity = &s.session.state.activity;
    let running = s
        .session
        .state
        .task
        .as_ref()
        .is_some_and(|t| !t.status.terminal());
    let key = format!("steps-{}", activity.task_id);
    // Open by itself while the person is needed; otherwise one line.
    let open = activity.needs_attention() != room(s).open.contains(&key);
    let mut body = col().w_full().gap(4.0);
    if running {
        body = body.child(timeline(s, k));
    }
    body = body.child(disclosure(k, &helpers::plain(&activity.summary()), open, {
        let key = key.clone();
        move |s: &mut App| toggle_open(s, &key)
    }));
    if open {
        body = body.child(step_list(s, k, activity));
    }
    body
}

/// Done, active and waiting stages of the running turn on one line.
fn timeline(s: &App, k: &Kit) -> El {
    let state = &s.session.state;
    let stages = timeline_steps(
        &state.activity,
        state.turns.latest_memory(),
        streaming_reply(s),
        Instant::now(),
    );
    let mut out = row().w_full().flex_wrap().gap(12.0).items_center();
    for (index, stage) in stages.into_iter().enumerate() {
        let (glyph, ink, word) = match stage.state {
            TimelineStepState::Done => (&icons::CHECK, k.c.text_faint, "done"),
            TimelineStepState::Active => (&icons::CHEVRON_RIGHT, k.c.text_accent, "in progress"),
            TimelineStepState::Waiting => (&icons::SHIELD, k.c.warning.fg, "waiting"),
            TimelineStepState::Failed => (&icons::ALERT, k.c.danger.fg, "failed"),
        };
        let mut words = stage.label.clone();
        if let Some(elapsed) = &stage.elapsed {
            words.push_str(&format!(" {elapsed}"));
        }
        out = out.child(
            row()
                .key(format!("stage-{index}"))
                .role("group")
                .label(format!("{}, {word}", stage.label))
                .gap(4.0)
                .items_center()
                .max_w_full()
                .child(rune::icon(glyph, 12.0).color(ink))
                .child(line(words, k.ty.small, ink)),
        );
    }
    out
}

pub fn step_list(s: &App, k: &Kit, activity: &Activity) -> El {
    let mut list = col().w_full().gap(2.0).role("list").label("Steps");
    if let Some(note) = activity.dropped_note() {
        list = list.child(para(helpers::plain(&note), k.ty.small, k.c.text_faint));
    }
    for step in &activity.steps {
        list = list.child(step_row(s, k, &activity.task_id, step));
    }
    list
}

fn step_row(s: &App, k: &Kit, task: &str, step: &Step) -> El {
    let title = step
        .title
        .clone()
        .or_else(|| step.tool.as_deref().map(tool_heading))
        .unwrap_or_else(|| step.label.clone());
    let (mark, word) = match step.phase {
        StepPhase::Running | StepPhase::Progress => (Spinner::new().size(14.0).build(k), "Running"),
        StepPhase::Done => (
            rune::icon(&icons::CHECK, 14.0).color(k.c.success.fg),
            "Done",
        ),
        StepPhase::Failed => (
            rune::icon(&icons::ALERT, 14.0).color(k.c.danger.fg),
            "Failed",
        ),
        StepPhase::WaitingApproval => (
            rune::icon(&icons::SHIELD, 14.0).color(k.c.warning.fg),
            "Waiting for approval",
        ),
    };
    let mut status = word.to_owned();
    if let Some(ms) = step.duration_ms.or_else(|| step.elapsed_ms(Instant::now())) {
        status.push_str(&format!(" · {}", format_duration(ms)));
    }
    let key = format!("step-{task}-{}", step.call_id);
    let has_details = step.input_summary.is_some()
        || step.result_summary.is_some()
        || step.detail.is_some()
        || !step.cards.is_empty();
    let open = room(s).open.contains(&key);
    let mut head = row()
        .w_full()
        .min_h(32.0)
        .items_center()
        .gap(8.0)
        .child(mark)
        .child(line(title.clone(), k.ty.ui, k.c.text_base).grow(1.0))
        .child(line(status, k.ty.small, k.c.text_muted));
    if has_details {
        let toggle = key.clone();
        head = head.child(
            IconButton::new(if open {
                &icons::CHEVRON_UP
            } else {
                &icons::CHEVRON_DOWN
            })
            .label(format!("Details of {title}"))
            .expanded(open)
            .variant(IconButtonVariant::Ghost)
            .side(28.0)
            .on_press(move |s: &mut App| toggle_open(s, &toggle))
            .build(k),
        );
    }
    let mut body = col().key(key.clone()).role("listitem").w_full().child(head);
    if step.phase == StepPhase::Failed {
        body = body.child(step_failure(s, k, step, &title));
    }
    if open && has_details {
        let mut details = col().w_full().gap(8.0).pl(22.0).pb(8.0);
        if let Some(input) = &step.input_summary {
            details = details.child(labelled(k, "Input", input));
        }
        for result in &step.cards {
            details = details.child(result_view(k, result));
        }
        if step.cards.is_empty()
            && let Some(summary) = &step.result_summary
        {
            details = details.child(labelled(k, "Result", summary));
        }
        if let Some(detail) = &step.detail {
            details = details.child(code_box(k, &format!("{key}-detail"), detail));
        }
        body = body.child(details);
    }
    body
}

fn labelled(k: &Kit, name: &str, value: &str) -> El {
    col()
        .w_full()
        .gap(2.0)
        .child(line(name.to_owned(), k.ty.small_medium, k.c.text_faint))
        .child(para(value.to_owned(), k.ty.ui, k.c.text_muted).selectable(true))
}

fn step_failure(s: &App, k: &Kit, step: &Step, title: &str) -> El {
    let session = &s.session;
    let idle = session
        .state
        .task
        .as_ref()
        .is_none_or(|t| t.status.terminal());
    let question = session
        .state
        .messages
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .map(|m| m.content.clone())
        .filter(|text| !text.is_empty());
    let mut body = col().w_full().gap(6.0).pl(22.0).pb(8.0);
    if let Some(error) = &step.error {
        body = body.child(para(helpers::plain(error), k.ty.ui, k.c.danger.fg).selectable(true));
    }
    let mut actions = row().w_full().flex_wrap().gap(8.0);
    match step.action {
        StepAction::Retry => {
            let enabled = idle && question.is_some();
            actions = actions.child(
                Button::new("Retry")
                    .variant(ButtonVariant::Neutral)
                    .help("Sends your last message again")
                    .disabled(!enabled)
                    .on_press(move |s: &mut App| {
                        if let Some(text) = question.clone() {
                            s.session.regenerate(text);
                        }
                    })
                    .build(k),
            );
        }
        StepAction::Keys => {
            actions = actions.child(button(
                k,
                "Open AI providers",
                ButtonVariant::Neutral,
                |s| {
                    s.session.open_section(Section::Providers);
                },
            ));
        }
        StepAction::Reconnect => {
            actions = actions.child(button(k, "Reconnect", ButtonVariant::Neutral, |s| {
                s.session.retry_link();
            }));
        }
        StepAction::None => {}
    }
    let another = retry_another_way_message(title);
    body.child(
        actions.child(
            Button::new("Try another way")
                .variant(ButtonVariant::Ghost)
                .help("Asks the bot to change its approach once")
                .disabled(!idle)
                .on_press(move |s: &mut App| s.session.regenerate(another.clone()))
                .build(k),
        ),
    )
}

/// One result of a step. Media opens in its own app; tables read as lines.
fn result_view(k: &Kit, result: &StepResult) -> El {
    let title = result
        .title
        .clone()
        .or_else(|| result.name.clone())
        .or_else(|| result.url.clone())
        .unwrap_or_else(|| "Result".to_owned());
    let mut body = col()
        .w_full()
        .gap(4.0)
        .child(para(title, k.ty.ui_medium, k.c.text_base));
    let mut facts: Vec<String> = [&result.voice, &result.model]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    facts.extend(result.size.map(helpers::size_label));
    if !facts.is_empty() {
        body = body.child(line(facts.join(" · "), k.ty.small, k.c.text_muted));
    }
    if let Some(value) = &result.text {
        body = body.child(para(value.clone(), k.ty.ui, k.c.text_muted).selectable(true));
    }
    if !result.rows.is_empty() {
        let table = std::iter::once(&result.columns)
            .filter(|columns| !columns.is_empty())
            .chain(&result.rows)
            .cloned()
            .collect::<Vec<_>>();
        body = body.child(super::preview::grid(k, &table));
    }
    let mut actions = row().gap(8.0);
    let mut any = false;
    if let Some(hash) = result.artifact.clone() {
        any = true;
        let save = hash.clone();
        actions = actions
            .child(button(k, "Open", ButtonVariant::Neutral, move |s| {
                s.session.open_artifact(hash.clone());
            }))
            .child(button(k, "Save as…", ButtonVariant::Ghost, move |s| {
                s.session.save_artifact_as(save.clone());
            }));
    } else if let Some(url) = result.url.clone().filter(|url| safe_link_url(url)) {
        any = true;
        actions = actions.child(button(k, "Open link", ButtonVariant::Neutral, move |s| {
            s.session.open_in_browser(url.clone());
        }));
    }
    if any { body.child(actions) } else { body }
}

/// Under a reply: what it did and what it remembered, one line until opened.
pub fn trace(s: &App, k: &Kit, turn: &str, message: &str) -> Option<El> {
    let state = &s.session.state;
    let trace = state.turns.get(turn).filter(|trace| !trace.is_empty())?;
    let key = format!("trace-{message}");
    let live = rows::steps_attached(s) && trace.activity.task_id == state.activity.task_id;
    let running = live && state.task.as_ref().is_some_and(|t| !t.status.terminal());
    let open = trace.activity.needs_attention() != room(s).open.contains(&key);
    let mut body = col().w_full();
    if running {
        body = body.child(timeline(s, k));
    }
    body = body.child(disclosure(k, &helpers::plain(&trace.summary()), open, {
        let key = key.clone();
        move |s: &mut App| toggle_open(s, &key)
    }));
    if !open {
        return Some(body);
    }
    if !trace.activity.steps.is_empty() {
        body = body.child(step_list(s, k, &trace.activity));
    }
    let pills = trace.memory.pills();
    if !pills.is_empty() {
        let mut memories = col()
            .w_full()
            .gap(4.0)
            .py(6.0)
            .role("list")
            .label("Memories");
        for (index, pill) in pills.iter().enumerate() {
            use serabot_desktop::turn_trace::MemoryPillRole;
            let word = match pill.role {
                MemoryPillRole::Recalled => "Used",
                MemoryPillRole::Saved if pill.pending => "Waiting for review",
                MemoryPillRole::Saved => "Saved",
            };
            memories = memories.child(
                row()
                    .key(format!("memory-{index}"))
                    .role("listitem")
                    .w_full()
                    .gap(8.0)
                    .help(helpers::plain(&pill.tooltip()))
                    .child(line(word, k.ty.small_medium, k.c.text_faint))
                    .child(
                        para(pill.full_text.clone(), k.ty.small, k.c.text_muted)
                            .grow(1.0)
                            .selectable(true),
                    ),
            );
        }
        body = body.child(memories);
    }
    if let Some(context) = &trace.context
        && !context.active_packs.is_empty()
    {
        body = body.child(para(
            format!("Tool packs in use: {}", context.active_packs.join(", ")),
            k.ty.small,
            k.c.text_muted,
        ));
    }
    Some(body)
}

/// Approve and Decline for the step that waits, when no approval card shows it.
pub fn waiting_step(s: &App, k: &Kit) -> Option<El> {
    let (local, _) = super::approvals::shown(s);
    let step = s.session.state.activity.waiting()?;
    let id = step.approval_id.as_deref()?;
    if local.iter().any(|approval| approval.id == id) {
        return None;
    }
    Some(
        col()
            .key("waiting-step")
            .role("group")
            .label("Needs your approval")
            .w_full()
            .gap(10.0)
            .padding(14.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_base)
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(rune::icon(&icons::SHIELD, 16.0).color(k.c.icon_muted))
                    .child(line("Needs your approval", k.ty.ui_medium, k.c.text_base)),
            )
            .child(para(step.label.clone(), k.ty.ui, k.c.text_base))
            .child(decision_buttons(s, k, id)),
    )
}
