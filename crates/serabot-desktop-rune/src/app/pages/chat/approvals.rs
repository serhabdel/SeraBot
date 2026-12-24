//! Approval cards above the composer. The rules are those of the Dioxus card
//! (`ui_cards.rs`): only this chat's approvals, plus everyone's on the main chat;
//! Approve allows the action once; nothing is preselected or focused; no standing
//! grant is offered here.

use rune::{El, col, row, text};
use rune_kit::{BadgeVariant, Button, ButtonVariant, Kit};
use serabot_desktop::workflows::{epoch_secs, now_secs};
use serabot_desktop::{Approval, ApprovalDecision, TaskStatus};

use super::helpers::{self, badge, line, para};
use super::{room, room_mut, toggle_open};
use crate::app::{App, icons, widgets};

pub fn tool_category(tool: &str) -> &'static str {
    let lower = tool.trim().to_ascii_lowercase();
    if lower == "project_check" || lower.starts_with("project_") {
        "Project check"
    } else if ["mail_", "agentmail_", "outlook.", "gmail."]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        "Mail"
    } else if lower.contains("onedrive") {
        "OneDrive"
    } else if lower.starts_with("browser_") || lower.starts_with("web_") {
        "Browser"
    } else {
        "Tool"
    }
}

pub fn risk(tier: Option<&str>) -> (&'static str, BadgeVariant) {
    match tier.map(str::trim) {
        Some("critical") => ("Critical risk", BadgeVariant::Danger),
        Some("elevated") => ("Elevated risk", BadgeVariant::Warning),
        _ => ("Standard risk", BadgeVariant::Subtle),
    }
}

/// This chat's own approvals, then those of other chats (main chat only).
pub fn partition<'a>(
    approvals: &'a [Approval],
    step_ids: &[&str],
    is_main: bool,
    task_awaiting: bool,
) -> (Vec<&'a Approval>, Vec<&'a Approval>) {
    let (local, rest): (Vec<_>, Vec<_>) = approvals.iter().partition(|approval| {
        step_ids.contains(&approval.id.as_str()) || (task_awaiting && step_ids.is_empty())
    });
    (local, if is_main { rest } else { Vec::new() })
}

/// Where the action goes: the words after "to", or the first address in the text.
pub fn destination(summary: &str) -> Option<String> {
    let after = summary
        .split_once(" -> ")
        .or_else(|| summary.split_once(" to "))
        .or_else(|| summary.split_once(" into "));
    if let Some((_, target)) = after {
        let cleaned = clean_destination(target);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    for token in summary.split_whitespace() {
        let token = token.trim_matches(|c: char| ",;)(\"'<>.".contains(c));
        if token.contains("://") {
            let host = host_of(token);
            if !host.is_empty() {
                return Some(host);
            }
        }
        if let Some((name, domain)) = token.split_once('@')
            && !name.is_empty()
            && domain.contains('.')
        {
            return Some(token.to_owned());
        }
    }
    None
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .to_owned()
}

fn clean_destination(raw: &str) -> String {
    let first = raw.trim().lines().next().unwrap_or_default().trim();
    if first.starts_with("http://") || first.starts_with("https://") {
        return host_of(first.split_whitespace().next().unwrap_or(first));
    }
    first.trim_end_matches(['.', ',', ';']).to_owned()
}

/// The first SHA-256 named in the summary.
pub fn artifact_hash(summary: &str) -> Option<String> {
    summary
        .split(|c: char| !c.is_ascii_hexdigit())
        .find(|token| token.len() == 64)
        .map(str::to_ascii_lowercase)
}

pub fn expiry(expires_at: &str, now: i64) -> String {
    let raw = expires_at.trim();
    if raw.is_empty() {
        return "Pending approval".to_owned();
    }
    let Some(until) = epoch_secs(raw) else {
        return format!("Expires {}", helpers::stamp(raw));
    };
    match until - now {
        left if left <= 0 => "Expired".to_owned(),
        left if left < 60 => format!("Expires in {left}s"),
        left if left < 3_600 => format!("Expires in {}m", left / 60),
        left if left < 86_400 && left % 3_600 >= 60 => {
            format!("Expires in {}h {}m", left / 3_600, (left % 3_600) / 60)
        }
        left if left < 86_400 => format!("Expires in {}h", left / 3_600),
        left => format!("Expires in {}d", left / 86_400),
    }
}

/// The sentence to read first, and the raw request behind it.
pub fn split_summary(summary: &str) -> (&str, Option<&str>) {
    match summary.split_once("\nPayload:") {
        Some((head, tail)) => {
            let (head, tail) = (head.trim(), tail.trim());
            (
                if head.is_empty() { summary } else { head },
                (!tail.is_empty()).then_some(tail),
            )
        }
        None => (summary.trim(), None),
    }
}

/// The approvals to show in this chat: `(mine, others)`.
pub fn shown(s: &App) -> (Vec<&Approval>, Vec<&Approval>) {
    let state = &s.session.state;
    let step_ids: Vec<&str> = state
        .activity
        .steps
        .iter()
        .filter_map(|step| step.approval_id.as_deref())
        .collect();
    let bot = s.session.conversation_bot(&s.session.conversation);
    let task_awaiting = state.task.as_ref().is_some_and(|task| {
        task.status == TaskStatus::AwaitingApproval && bot.as_deref() == Some(task.bot.as_str())
    });
    partition(
        &state.approvals,
        &step_ids,
        s.session.conversation == "dir:main",
        task_awaiting,
    )
}

pub fn view(s: &App, k: &Kit) -> Vec<El> {
    let (local, global) = shown(s);
    let bot = s
        .session
        .state
        .task
        .as_ref()
        .filter(|task| task.status == TaskStatus::AwaitingApproval)
        .map(|task| task.bot.clone())
        .or_else(|| s.session.conversation_bot(&s.session.conversation));
    let mut out: Vec<El> = local
        .into_iter()
        .map(|approval| card(s, k, approval, bot.as_deref()))
        .collect();
    if !global.is_empty() {
        out.push(helpers::line(
            "Waiting in other chats",
            k.ty.small_medium,
            k.c.text_muted,
        ));
        out.extend(
            global
                .into_iter()
                .map(|approval| card(s, k, approval, None)),
        );
    }
    out
}

pub(super) fn decide(s: &mut App, id: &str, decision: ApprovalDecision) {
    let until = helpers::now_ms() + helpers::BUSY_MS;
    room_mut(s).busy.insert(id.to_owned(), until);
    s.session.decide(id.to_owned(), decision);
}

pub(super) fn is_busy(s: &App, id: &str) -> bool {
    room(s)
        .busy
        .get(id)
        .is_some_and(|until| *until > helpers::now_ms())
}

/// Approve and Decline, side by side. Neither is a default button.
pub(super) fn decision_buttons(s: &App, k: &Kit, id: &str) -> El {
    let busy = is_busy(s, id);
    let (yes, no) = (id.to_owned(), id.to_owned());
    row()
        .gap(8.0)
        .items_center()
        .child(
            Button::new("Approve")
                .variant(ButtonVariant::Submit)
                .disabled(busy)
                .on_press(move |s: &mut App| decide(s, &yes, ApprovalDecision::Once))
                .build(k)
                .key(format!("approve-{id}")),
        )
        .child(
            Button::new("Decline")
                .variant(ButtonVariant::Neutral)
                .disabled(busy)
                .on_press(move |s: &mut App| decide(s, &no, ApprovalDecision::Deny))
                .build(k)
                .key(format!("decline-{id}")),
        )
}

fn card(s: &App, k: &Kit, approval: &Approval, bot: Option<&str>) -> El {
    let (headline, payload) = split_summary(&approval.summary);
    let (risk_label, risk_variant) = risk(approval.risk_tier.as_deref());
    let left = expiry(&approval.expires_at, now_secs());
    let expired = left == "Expired";
    let who = match bot {
        Some(bot) => format!("{} needs your approval", s.session.bot_display_name(bot)),
        None => "A bot needs your approval".to_owned(),
    };
    let mut head = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(widgets::icon(k, &icons::SHIELD, 16.0))
        .child(line(who.clone(), k.ty.ui_medium, k.c.text_base))
        .child(badge(k, risk_label, risk_variant))
        .child(badge(
            k,
            tool_category(&approval.tool),
            BadgeVariant::Subtle,
        ));
    head = head.child(text(left).font(k.ty.small).color(if expired {
        k.c.danger.fg
    } else {
        k.c.text_muted
    }));
    let mut card = col()
        .key(format!("approval-{}", approval.id))
        .role("group")
        .label(who)
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
        .child(head)
        .child(para(headline, k.ty.ui, k.c.text_base).selectable(true));
    let mut facts = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(12.0)
        .child(line(approval.tool.clone(), k.ty.mono, k.c.text_muted));
    if let Some(target) = destination(headline) {
        facts = facts.child(line(
            format!("Goes to {}", helpers::preview(&target, 80)),
            k.ty.small,
            k.c.text_muted,
        ));
    }
    if let Some(hash) = artifact_hash(&approval.summary) {
        facts = facts.child(
            Button::new("Preview file")
                .variant(ButtonVariant::Ghost)
                .icon(&icons::EYE)
                .on_press(move |s: &mut App| s.session.open_preview_dock(&hash))
                .build(k),
        );
    }
    card = card.child(facts);
    if let Some(payload) = payload {
        let key = format!("payload-{}", approval.id);
        let open = room(s).open.contains(&key);
        card = card.child(super::live::disclosure(k, "Technical details", open, {
            let key = key.clone();
            move |s: &mut App| toggle_open(s, &key)
        }));
        if open {
            card = card.child(super::live::code_box(k, &format!("{key}-text"), payload));
        }
    }
    card.child(decision_buttons(s, k, &approval.id))
}
