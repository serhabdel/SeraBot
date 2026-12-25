//! Who answers in a group chat, and the rules they all read first.

use rune::{El, TextEdit, Tx, col, row};
use rune_kit::{
    BadgeVariant, Button, ButtonVariant, Callout, Dialog, Kit, SegmentedControl, Skeleton, TextArea,
};
use serabot_desktop::session::Session;
use serabot_desktop::{TeamMode, teams};

use super::helpers::{self, badge, button, line, para};
use super::{room, room_mut};
use crate::app::{App, widgets};

const MAX_RULES: usize = 4_000;

pub fn open(s: &mut App) {
    let conversation = s.session.conversation.clone();
    if s.session
        .state
        .team
        .as_ref()
        .is_none_or(|t| t.conversation_id != conversation)
    {
        s.session.refresh_team();
    }
    s.session.open_settings_for_conversation();
}

/// The dialog of a group. A bot's settings belong to the bots page.
pub fn overlay(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let session = &s.session;
    if !session.bot_settings.open
        || session.bot_settings.bot.is_some()
        || !teams::is_room(&session.conversation)
    {
        return;
    }
    let mut body = col().w_full().gap(20.0);
    if let Some(error) = &session.state.team_error {
        body = body.child(
            Callout::danger()
                .title(helpers::plain(error))
                .build(k)
                .role("alert"),
        );
    }
    body = body.child(members(session, k)).child(rules(s, k));
    Dialog::new("group-settings", session.conversation_title())
        .open(true)
        .width(520.0)
        .child(body)
        .on_close(|s: &mut App| s.session.close_bot_settings())
        .build(k, layer);
}

fn members(session: &Session, k: &Kit) -> El {
    let state = &session.state;
    let body = col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Who is in this chat"));
    let Some(team) = &state.team else {
        return if state.team_loading {
            body.child(Skeleton::new().lines(3).build(k))
        } else {
            body.child(button(k, "Load members", ButtonVariant::Neutral, |s| {
                s.session.refresh_team();
            }))
        };
    };
    let modes = [TeamMode::Selected, TeamMode::All];
    let mut body = body.child(
        SegmentedControl::new(
            &modes.map(teams::mode_label),
            modes.iter().position(|mode| *mode == team.mode),
        )
        .label("Who answers")
        .fit()
        .on_pick(move |s: &mut App, i, _: &mut Tx| {
            if let Some(mode) = modes.get(i) {
                s.session.set_team_mode(*mode);
            }
        })
        .build(k),
    );
    let ids = teams::member_ids(team);
    if ids.is_empty() {
        body = body.child(widgets::muted(
            k,
            "Nobody is picked, so every bot that is switched on can answer.",
        ));
    }
    for id in ids {
        let ready = state
            .listed_bots
            .iter()
            .any(|bot| bot.id == id && bot.enabled && bot.live);
        let name = session.bot_display_name(&id);
        let remove = id.clone();
        body = body.child(
            member_row(session, k, &id)
                .child(badge(
                    k,
                    if ready { "Ready" } else { "Off" },
                    if ready {
                        BadgeVariant::Success
                    } else {
                        BadgeVariant::Neutral
                    },
                ))
                .child(
                    Button::new("Remove")
                        .help(format!("Remove {name}"))
                        .variant(ButtonVariant::Ghost)
                        .disabled(state.team_loading)
                        .on_press(move |s: &mut App| s.session.remove_team_member(remove.clone()))
                        .build(k)
                        .key(format!("remove-{id}")),
                ),
        );
    }
    for id in teams::available_bots(&state.listed_bots, team) {
        let name = session.bot_display_name(&id);
        let add = id.clone();
        body = body.child(
            member_row(session, k, &id).child(
                Button::new("Add")
                    .help(format!("Add {name}"))
                    .variant(ButtonVariant::Neutral)
                    .disabled(state.team_loading)
                    .on_press(move |s: &mut App| s.session.add_team_member(add.clone()))
                    .build(k)
                    .key(format!("add-{id}")),
            ),
        );
    }
    body
}

fn member_row(session: &Session, k: &Kit, id: &str) -> El {
    row()
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .child(helpers::avatar(k, &session.bot_avatar(id), 24.0))
        .child(line(session.bot_display_name(id), k.ty.ui, k.c.text_base).grow(1.0))
}

/// The editor of the group rules, holding what the session holds. A pure
/// accessor: the runtime borrows it several times around one edit, so it must
/// never write — the session text is synced in by [`sync_rules_draft`]
/// before the view builds.
fn rules_mut(s: &mut App) -> &mut TextEdit {
    &mut room_mut(s).rules
}

/// Takes the session's rules draft into the room's editor. Runs from the
/// app's frame poll before the view builds, so the box shows and edits what
/// the session holds even when the team record arrived elsewhere.
pub(crate) fn sync_rules_draft(s: &mut App) {
    if room(s).rules.text != s.session.team_rules_draft {
        let text = s.session.team_rules_draft.clone();
        room_mut(s).rules.replace_text(&text);
    }
}

fn rules(s: &App, k: &Kit) -> El {
    let session = &s.session;
    let mut edit = room(s).rules.clone();
    if edit.text != session.team_rules_draft {
        edit.replace_text(&session.team_rules_draft);
    }
    let saved = session
        .state
        .team
        .as_ref()
        .map_or("", |team| team.rules.trim());
    let count = edit.text.trim().chars().count();
    let long = count > MAX_RULES;
    let busy = session.state.team_loading;
    let dirty = edit.text.trim() != saved;
    col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Group rules"))
        .child(widgets::muted(
            k,
            "Every bot in this group reads these before it answers.",
        ))
        .child(
            TextArea::new(&edit)
                .auto_grow(3, 8)
                .width(None)
                .label("Group rules")
                .placeholder("For example: answer in English, name your sources, keep it short.")
                .on_edit(rules_mut)
                .return_inserts_newline(true)
                .on_change(|s: &mut App, _: &mut Tx| {
                    s.session.team_rules_draft = room(s).rules.text.clone();
                })
                .build(k)
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    para(
                        format!("{count} of {MAX_RULES} characters"),
                        k.ty.small,
                        if long { k.c.danger.fg } else { k.c.text_muted },
                    )
                    .grow(1.0),
                )
                .child(
                    Button::new(if busy { "Saving…" } else { "Save rules" })
                        .variant(ButtonVariant::Submit)
                        .disabled(busy || long || !dirty || session.state.team.is_none())
                        .on_press(|s: &mut App| s.session.save_team_rules())
                        .build(k)
                        .key("save-rules"),
                ),
        )
}
