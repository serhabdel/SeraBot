//! Home: what needs the person now. Approvals, paused routines and reviews,
//! the triage lane, today's tasks and events, the automation freeze, and the
//! governance numbers as one quiet line.

use rune::{Cx, El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, Skeleton};
use serabot_desktop::provider_accounts::{QuotaView, quota_view};
use serabot_desktop::session::{Section, Session, SettingsSection};
use serabot_desktop::theme::Tone;
use serabot_desktop::{
    ApprovalDecision, OverviewSummary, TaskEntry, TriageFeedRecord, WaitReplyTrackerRecord,
};

use super::tasks::model;
use super::workflows::{remote::Remote, shared};
use crate::app::{App, Scene, icons, widgets};

#[derive(Default)]
pub struct State {
    pub remote: Remote,
    /// The freeze dialog: `true` asks to pause, `false` to resume.
    pub confirm_freeze: Option<bool>,
}

/// What the page reads when it opens.
fn load(s: &mut App) {
    let creds = s.session.credentials.clone();
    s.ui.home.remote.load_overview(creds.clone());
    s.ui.home.remote.load_triage(creds.clone());
    s.ui.home.remote.load_mail_unread(creds);
    let today = model::today_iso();
    let tomorrow = model::offset_iso(&today, 1);
    s.session.load_task_calendar(today, tomorrow);
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let session = &s.session;
    let state = &s.ui.home;
    state.remote.wake(cx);
    let data = state.remote.lock();
    let overview = data.overview.as_ref();
    let name = session
        .state
        .user
        .as_ref()
        .map(|u| {
            if u.display_name.trim().is_empty() {
                u.email.trim().to_owned()
            } else {
                u.display_name.trim().to_owned()
            }
        })
        .filter(|n| !n.is_empty());
    let title = match name {
        Some(name) => format!("Today, {name}"),
        None => "Today".to_owned(),
    };

    let mut actions = row()
        .items_center()
        .gap(8.0)
        .child(shared::hook("home-mount".into(), load));
    if overview.is_some_and(|o| !o.automation_frozen) {
        actions = actions.child(
            Button::new("Freeze automation")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.home.confirm_freeze = Some(true))
                .build(k),
        );
    }
    actions = actions.child(
        Button::new("Open chat")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut App| s.session.open_section(Section::Chat))
            .build(k),
    );

    let mut blocks = vec![glance(k, session, overview, data.mail_unread)];
    if let Some(error) = &data.error {
        blocks.push(shared::error_line(k, error));
    }
    if let Some(overview) = overview.filter(|o| o.automation_frozen) {
        let reason = overview
            .automation_freeze_reason
            .as_deref()
            .unwrap_or("All scheduled routines are paused.");
        blocks.push(shared::notice(
            k,
            &format!("Automation is frozen. {reason}"),
            Some(shared::button(k, "Resume automation", |s| {
                s.ui.home.confirm_freeze = Some(false);
            })),
        ));
    }
    blocks.push(needs_you(k, session, overview));
    blocks.push(triage(
        k,
        data.triage.as_ref(),
        &data.trackers,
        data.triage_error.as_deref(),
        data.triage_notice.as_deref(),
        data.busy > 0,
    ));
    blocks.push(today(k, session));
    blocks.push(recent(k, session));
    if let Some(block) = usage(k, session) {
        blocks.push(block);
    }

    if let Some(freeze) = state.confirm_freeze {
        freeze_dialog(k, freeze, layer);
    }
    widgets::page_with(
        k,
        &title,
        "Everything waiting for you across chats, approvals, mail and tasks.",
        Some(actions),
        blocks,
    )
}

fn freeze_dialog(k: &Kit, freeze: bool, layer: &mut Vec<El>) {
    let (title, description, confirm) = if freeze {
        (
            "Freeze automation?",
            "No scheduled routine runs until you resume. Chats and approvals keep working.",
            "Freeze automation",
        )
    } else {
        (
            "Resume automation?",
            "Scheduled routines run again on their schedules.",
            "Resume automation",
        )
    };
    Dialog::new("home-freeze", title)
        .description(description)
        .width(420.0)
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.ui.home.confirm_freeze = None)
        .child(shared::footer(vec![
            shared::ghost(k, "Cancel", |s| s.ui.home.confirm_freeze = None),
            Button::new(confirm)
                .variant(ButtonVariant::Submit)
                .on_press(move |s: &mut App| {
                    s.ui.home.confirm_freeze = None;
                    let creds = s.session.credentials.clone();
                    s.ui.home
                        .remote
                        .set_frozen(creds, freeze, "Emergency pause from Today");
                })
                .build(k),
        ]))
        .build(k, layer);
}

/// One wrapped line of numbers, each opening where it comes from.
fn glance(k: &Kit, session: &Session, o: Option<&OverviewSummary>, mail: Option<u32>) -> El {
    let stat = |key: &str, number: usize, label: String, on: fn(&mut App)| {
        row()
            .key(format!("stat-{key}"))
            .role("button")
            .label(format!("{number} {label}"))
            .focusable(true)
            .h(36.0)
            .items_center()
            .gap(6.0)
            .px(8.0)
            .radius(k.radius.md)
            .hover_fill(k.c.hover)
            .on_press(on)
            .child(
                text(number.to_string())
                    .font(k.ty.body_medium)
                    .color(k.c.text_base),
            )
            .child(text(label).font(k.ty.small).color(k.c.text_muted))
    };
    let runs = serabot_desktop::runs::active_count(&session.state.runs.rows);
    let open_tasks = session
        .state
        .tasks
        .iter()
        .filter(|t| t.status != "done" && t.status != "completed")
        .count();
    let mut line = row()
        .w_full()
        .flex_wrap()
        .gap(4.0)
        .label("At a glance")
        .child(stat("runs", runs, "active runs".into(), |s| {
            s.session.open_section(Section::Chat)
        }))
        .child(stat("tasks", open_tasks, "open tasks".into(), |s| {
            s.session.open_section(Section::Tasks)
        }));
    if let Some(mail) = mail {
        line = line.child(stat("mail", mail as usize, "unread mail".into(), |s| {
            s.session.open_section(Section::Mail)
        }));
    }
    if let Some(o) = o {
        let hits = format!("action boundaries ({} blocked or gated)", o.boundary_hits);
        let python = if o.python_ready {
            "custom tools (Python ready)"
        } else {
            "custom tools (Python idle)"
        };
        line = line
            .child(stat(
                "paused",
                o.paused_routines.len(),
                "paused routines".into(),
                |s| s.session.open_section(Section::Workflows),
            ))
            .child(stat(
                "skills",
                o.pending_skill_proposals,
                "proposed skills".into(),
                |s| s.session.open_settings_section_page(SettingsSection::Tools),
            ))
            .child(stat("boundaries", o.active_boundaries, hits, |s| {
                s.session
                    .open_settings_section_page(SettingsSection::Safety)
            }))
            .child(stat("tools", o.custom_tools_enabled, python.into(), |s| {
                s.session.open_settings_section_page(SettingsSection::Tools)
            }))
            .child(stat(
                "reviews",
                o.pending_memory_reviews,
                "memory reviews".into(),
                |s| s.session.open_section(Section::Memory),
            ))
            .child(stat(
                "evals",
                o.eval_failing_count,
                "failing safety evals".into(),
                |s| {
                    s.session
                        .open_settings_section_page(SettingsSection::Safety)
                },
            ));
    }
    line
}

/// Settings lives on its own page: go there, on the section asked for.
trait OpenSettings {
    fn open_settings_section_page(&mut self, section: SettingsSection);
}

impl OpenSettings for Session {
    fn open_settings_section_page(&mut self, section: SettingsSection) {
        self.open_section(Section::Settings);
        self.open_settings_section(section);
    }
}

fn row_line(k: &Kit, key: String, title: El, detail: El, actions: Vec<El>) -> El {
    col()
        .key(key)
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .py(4.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(title)
                        .child(detail),
                )
                .children(actions),
        )
        .child(shared::divider(k))
}

fn title_text(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.ui_medium)
        .color(k.c.text_base)
        .wrap()
}

fn needs_you(k: &Kit, session: &Session, overview: Option<&OverviewSummary>) -> El {
    let approvals = &session.state.approvals;
    let mut rows = Vec::new();
    for approval in approvals.iter().take(4) {
        let headline = approval
            .summary
            .split_once("\nPayload:")
            .map(|(head, _)| head.trim())
            .filter(|head| !head.is_empty())
            .unwrap_or(approval.summary.trim());
        let mut name = row()
            .items_center()
            .gap(8.0)
            .child(title_text(k, &approval.tool));
        if let Some(tier) = approval.risk_tier.as_deref().filter(|t| !t.is_empty()) {
            name = name.child(shared::faint(k, format!("{tier} risk")));
        }
        let (allow, deny) = (approval.id.clone(), approval.id.clone());
        rows.push(row_line(
            k,
            format!("approval-{}", approval.id),
            name,
            shared::small(k, headline),
            vec![
                Button::new("Allow")
                    .variant(ButtonVariant::Neutral)
                    .on_press(move |s: &mut App| {
                        s.session.decide(allow.clone(), ApprovalDecision::Once)
                    })
                    .build(k)
                    .key(format!("allow-{}", approval.id)),
                Button::new("Deny")
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut App| {
                        s.session.decide(deny.clone(), ApprovalDecision::Deny)
                    })
                    .build(k)
                    .key(format!("deny-{}", approval.id)),
            ],
        ));
    }
    if let Some(overview) = overview {
        for routine in &overview.paused_routines {
            let reason = routine
                .paused_reason
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or("No reason was given.");
            let name = routine.name.clone();
            rows.push(row_line(
                k,
                format!("paused-{}", routine.name),
                title_text(k, &format!("Routine {} is paused", routine.name)),
                shared::small(
                    k,
                    format!(
                        "{} failures in a row. {reason}",
                        routine.consecutive_failures
                    ),
                ),
                vec![
                    shared::button(k, "Reset and resume", move |s| {
                        s.session
                            .save_workflow_routine(name.clone(), Some(true), None, None);
                        let creds = s.session.credentials.clone();
                        s.ui.home.remote.load_overview(creds);
                    })
                    .key(format!("resume-{}", routine.name)),
                ],
            ));
        }
        // One review queue row: pending count, key, title, detail and the action.
        type ReviewRow = (
            usize,
            &'static str,
            &'static str,
            &'static str,
            fn(&mut App),
        );
        let reviews: [ReviewRow; 3] = [
            (
                overview.pending_skill_proposals,
                "skills",
                "Proposed skills to review",
                "Nothing a bot proposes is used until you approve it.",
                |s| s.session.open_settings_section_page(SettingsSection::Tools),
            ),
            (
                overview.pending_memory_reviews,
                "memory",
                "Memory reviews waiting",
                "Check what your bots remembered this week.",
                |s| s.session.open_section(Section::Memory),
            ),
            (
                overview.eval_failing_count,
                "evals",
                "Safety evals failing",
                "A guardrail no longer behaves as expected.",
                |s| {
                    s.session
                        .open_settings_section_page(SettingsSection::Safety)
                },
            ),
        ];
        for (count, key, title, detail, open) in reviews {
            if count == 0 {
                continue;
            }
            rows.push(row_line(
                k,
                format!("review-{key}"),
                title_text(k, &format!("{title}: {count}")),
                shared::small(k, detail),
                vec![shared::button(k, "Review", open).key(format!("review-{key}-open"))],
            ));
        }
    }
    let count = rows.len();
    let mut body = rows;
    if body.is_empty() {
        if !session.state.approvals_loaded && overview.is_none() {
            body.push(Skeleton::new().lines(2).build(k));
        } else {
            body.push(widgets::muted(
                k,
                "Nothing is waiting for you. Actions that need your approval show up here.",
            ));
        }
    }
    shared::section(
        k,
        "Needs you",
        (count > 0).then_some(count),
        vec![shared::ghost(k, "All approvals", |s| {
            s.session
                .open_settings_section_page(SettingsSection::Safety)
        })],
        body,
    )
}

fn channel_label(channel: &str) -> &str {
    match channel {
        "mail" => "Mail",
        "whatsapp" => "WhatsApp",
        "telegram" => "Telegram",
        other => other,
    }
}

fn urgency(k: &Kit, value: &str) -> El {
    match value {
        "critical" => shared::status(k, &icons::ALERT_CIRCLE, "Critical", k.c.danger.fg),
        "elevated" => shared::status(k, &icons::ALERT, "Elevated", k.c.warning.fg),
        _ => shared::status(k, &icons::CHAT, "Standard", k.c.text_muted),
    }
}

fn triage(
    k: &Kit,
    feed: Option<&TriageFeedRecord>,
    trackers: &[WaitReplyTrackerRecord],
    error: Option<&str>,
    note: Option<&str>,
    busy: bool,
) -> El {
    let refresh = Button::new("Refresh")
        .variant(ButtonVariant::Ghost)
        .disabled(busy)
        .on_press(|s: &mut App| {
            let creds = s.session.credentials.clone();
            s.ui.home.remote.load_triage(creds);
        })
        .build(k)
        .key("triage-refresh");
    let mut body = Vec::new();
    if let Some(feed) = feed {
        let c = &feed.counts;
        body.push(shared::small(
            k,
            format!(
                "{} critical, {} elevated, {} standard. Nothing sends from here: replies still need your approval.",
                c.critical, c.elevated, c.standard
            ),
        ));
    }
    if let Some(error) = error {
        body.push(shared::error_line(
            k,
            &format!("Could not update triage. {error}"),
        ));
    }
    if let Some(note) = note {
        body.push(shared::small(k, note).role("status"));
    }
    match feed {
        None if busy => body.push(Skeleton::new().lines(3).build(k)),
        None => body.push(widgets::muted(
            k,
            "Urgent mail, WhatsApp and Telegram messages are sorted here.",
        )),
        Some(feed) if feed.items.is_empty() => {
            body.push(widgets::muted(k, "Nothing needs triage right now."))
        }
        Some(feed) => {
            for item in &feed.items {
                let (snooze, archive) = (item.id.clone(), item.id.clone());
                let title = row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(urgency(k, &item.urgency))
                    .child(shared::faint(
                        k,
                        format!("{} · {}", channel_label(&item.channel), item.source_id),
                    ));
                let detail = col()
                    .w_full()
                    .gap(2.0)
                    .child(title_text(k, &item.subject))
                    .child(shared::small(k, item.snippet.clone()));
                body.push(row_line(
                    k,
                    format!("triage-{}", item.id),
                    title,
                    detail,
                    vec![
                        Button::new("Snooze 1h")
                            .variant(ButtonVariant::Ghost)
                            .disabled(busy)
                            .on_press(move |s: &mut App| {
                                let creds = s.session.credentials.clone();
                                s.ui.home.remote.triage_act(creds, snooze.clone(), true);
                            })
                            .build(k)
                            .key(format!("snooze-{}", item.id)),
                        Button::new("Archive")
                            .variant(ButtonVariant::Ghost)
                            .disabled(busy)
                            .on_press(move |s: &mut App| {
                                let creds = s.session.credentials.clone();
                                s.ui.home.remote.triage_act(creds, archive.clone(), false);
                            })
                            .build(k)
                            .key(format!("archive-{}", item.id)),
                    ],
                ));
            }
        }
    }
    if !trackers.is_empty() {
        body.push(title_text(k, "Waiting for a reply"));
        for tracker in trackers {
            let due = model::iso_from_epoch(tracker.due_at);
            body.push(shared::small(
                k,
                format!(
                    "{}: watching {}, {}, due {due}",
                    channel_label(&tracker.channel),
                    tracker.source_id,
                    tracker.status
                ),
            ));
        }
    }
    let count = feed.map(|f| f.items.len()).filter(|n| *n > 0);
    shared::section(k, "Triage", count, vec![refresh], body)
}

fn today(k: &Kit, session: &Session) -> El {
    let day = model::today_iso();
    let due: Vec<&TaskEntry> = session
        .state
        .tasks
        .iter()
        .filter(|t| t.status != "done")
        .filter(|t| {
            t.due
                .as_deref()
                .map(model::format_due_date)
                .is_some_and(|d| model::is_valid_iso_date(&d) && d <= day)
        })
        .collect();
    let mut body = Vec::new();
    for event in session
        .state
        .task_events
        .iter()
        .filter(|e| e.start.starts_with(&day))
    {
        body.push(
            row()
                .key(format!("event-{}", event.id))
                .w_full()
                .items_center()
                .gap(12.0)
                .px(8.0)
                .py(8.0)
                .child(
                    el().w(96.0)
                        .child(shared::faint(k, model::event_time(event))),
                )
                .child(
                    text(event.title.clone())
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(shared::faint(
                    k,
                    model::event_provider_label(&event.provider),
                )),
        );
    }
    for task in due.iter().take(6) {
        let overdue = model::is_overdue(task.due.as_deref(), &task.status, &day);
        let when = if overdue {
            shared::warn(k, "Overdue")
        } else {
            shared::faint(k, "Due today")
        };
        body.push(shared::press_row(
            k,
            format!("today-task-{}", task.id),
            &task.title,
            |s| s.session.open_section(Section::Tasks),
            vec![
                el().w(96.0).child(when),
                text(task.title.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
                rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.icon_muted),
            ],
        ));
    }
    if body.is_empty() {
        if session.state.tasks_loaded {
            body.push(widgets::muted(k, "No tasks or events are due today."));
        } else {
            body.push(Skeleton::new().lines(2).build(k));
        }
    }
    shared::section(
        k,
        "Due today",
        None,
        vec![shared::ghost(k, "Open tasks", |s| {
            s.session.open_section(Section::Tasks)
        })],
        body,
    )
}

fn recent(k: &Kit, session: &Session) -> El {
    let mut body = Vec::new();
    for conversation in session.state.conversations.iter().take(5) {
        let id = conversation.id.clone();
        let title = conversation.display_title().to_owned();
        let preview = conversation
            .last_message
            .as_ref()
            .map(|m| m.text.replace('\n', " "))
            .unwrap_or_default();
        let mut copy = col().grow(1.0).min_w(0.0).gap(2.0).child(
            text(title.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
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
        body.push(shared::press_row(
            k,
            format!("chat-{}", conversation.id),
            &title,
            move |s| {
                s.session.open_conversation(id.clone());
                s.session.open_section(Section::Chat);
            },
            vec![
                copy,
                rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.icon_muted),
            ],
        ));
    }
    if body.is_empty() {
        if session.state.conversations_loaded {
            body.push(widgets::muted(k, "Start a new chat to get going."));
        } else {
            body.push(Skeleton::new().lines(2).build(k));
        }
    }
    shared::section(
        k,
        "Recent conversations",
        None,
        vec![shared::ghost(k, "All chats", |s| {
            s.session.open_section(Section::Chat)
        })],
        body,
    )
}

fn provider_name(id: &str) -> String {
    if id == "default" {
        return "Default provider".into();
    }
    let mut chars = id.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn grouped(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if value < 0 {
        out.insert(0, '-');
    }
    out
}

fn usage(k: &Kit, session: &Session) -> Option<El> {
    let mut body = Vec::new();
    if let Some(usage) = &session.state.usage {
        body.push(shared::small(
            k,
            format!(
                "{} calls and {} tokens in the current window.",
                grouped(usage.totals.calls),
                grouped(usage.totals.total_tokens)
            ),
        ));
    }
    for provider in &session.state.providers {
        for account in &provider.accounts {
            let Some(QuotaView::Meter(meter)) = account.quota.as_ref().and_then(quota_view) else {
                continue;
            };
            let color = match meter.tone {
                Tone::Danger => k.c.danger.fg,
                Tone::Warn => k.c.warning.fg,
                _ => k.c.text_accent,
            };
            let resets = meter
                .resets_at
                .as_ref()
                .map(|r| format!(", resets {r}"))
                .unwrap_or_default();
            body.push(
                col()
                    .key(format!("quota-{}-{}", provider.id, account.id))
                    .w_full()
                    .gap(4.0)
                    .child(shared::small(
                        k,
                        format!(
                            "{} · {}: {}{resets}",
                            provider_name(&provider.id),
                            account.label,
                            meter.label
                        ),
                    ))
                    .child(
                        rune_kit::Progress::new(Some(meter.percent_used as f32 / 100.0))
                            .color(color)
                            .height(6.0)
                            .label(format!("{} percent used", meter.percent_used))
                            .build(k),
                    ),
            );
        }
    }
    if body.is_empty() {
        return None;
    }
    Some(shared::section(
        k,
        "Usage and plan quota",
        None,
        vec![shared::ghost(k, "Full report", |s| {
            s.session.open_settings_section_page(SettingsSection::Usage)
        })],
        body,
    ))
}

pub const SCENES: &[Scene] = &[
    ("home", |app| scenes::full(app)),
    ("home-empty", |app| scenes::empty(app)),
    ("home-loading", |app| {
        crate::app::shell::signed_in(app, Section::Home);
    }),
    ("home-frozen", |app| {
        scenes::full(app);
        if let Some(o) = app.ui.home.remote.lock().overview.as_mut() {
            o.automation_frozen = true;
            o.automation_freeze_reason = Some("Emergency pause from Today".into());
        }
    }),
    ("home-freeze-dialog", |app| {
        scenes::full(app);
        app.ui.home.confirm_freeze = Some(true);
    }),
    ("home-failed", |app| {
        scenes::empty(app);
        let mut data = app.ui.home.remote.lock();
        data.triage = None;
        data.triage_error = Some("The server did not answer. Try again.".into());
        data.error = Some("Could not load the overview. The server did not answer.".into());
    }),
];

mod scenes;

#[cfg(test)]
mod tests;
