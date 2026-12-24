//! Which model answers the next message, through which account, and how long it thinks.

use rune::{El, Key, KeyEvent, Tx, col, row};
use rune_kit::{
    Button, ButtonVariant, IconButton, IconButtonVariant, Kit, Placement, Popover, ScrollBar as _,
    SegmentedControl, TextInput,
};
use serabot_desktop::picker_search::{self, Standing};
use serabot_desktop::provider_view::{self, PickerRow};
use serabot_desktop::{CatalogEntry, branding, route_chip};

use super::helpers::{self, line, para};
use super::{Popup, close_popup, header, room, room_mut, toggle_popup};
use crate::app::{App, icons};

const AUTO: &str = "auto";

/// Models are picked per bot chat; a group's bots each keep their own.
pub fn shown(s: &App) -> bool {
    let session = &s.session;
    session.state.catalog.is_some()
        && session.conversation_bot(&session.conversation).is_some()
        && (session.conversation.starts_with("dir:")
            || header::conversation(s).is_some_and(|chat| chat.branched_from.is_some()))
}

fn provider_name(s: &App, id: &str) -> String {
    let kind = s
        .session
        .state
        .providers
        .iter()
        .find(|provider| provider.id == id)
        .map_or(id, |provider| provider.kind.as_str());
    provider_view::display_name(
        id,
        kind,
        branding::brand_label(id).or_else(|| branding::brand_label(kind)),
    )
}

fn catalog_rows(s: &App) -> Vec<PickerRow> {
    let Some(catalog) = &s.session.state.catalog else {
        return Vec::new();
    };
    if !catalog.entries.is_empty() {
        return provider_view::picker_rows(&catalog.entries, helpers::human_model);
    }
    // An older server sends only model ids per provider.
    let plain: Vec<CatalogEntry> = catalog
        .providers
        .iter()
        .flat_map(|provider| {
            provider.models.iter().map(|model| CatalogEntry {
                provider: provider.id.clone(),
                model: model.clone(),
                data_egress_approved: provider.data_egress_approved,
                name: None,
                context_length: None,
                tags: Vec::new(),
                thinking: Vec::new(),
                account_ids: Vec::new(),
            })
        })
        .collect();
    provider_view::picker_rows(&plain, helpers::human_model)
}

/// The rows that match, best first: favorites, then recent, then the rest.
fn ranked(s: &App, all: Vec<PickerRow>) -> Vec<PickerRow> {
    let pick = &room(s).model;
    let needle = pick.query.text.trim().to_lowercase();
    let prefs = &s.session.prefs;
    let mut kept: Vec<(i32, usize, PickerRow)> = all
        .into_iter()
        .filter(|row| {
            pick.provider
                .as_ref()
                .is_none_or(|only| *only == row.provider)
        })
        .filter_map(|row| {
            let score = if needle.is_empty() {
                0
            } else {
                let provider = provider_name(s, &row.provider);
                picker_search::best_score(
                    &needle,
                    &[(&row.title, 3), (&row.model, 2), (&provider, 1)],
                )?
            };
            let order = match picker_search::standing(
                &row.value,
                &prefs.favorite_models,
                &prefs.recent_models,
            ) {
                Standing::Favorite(at) => at,
                Standing::Recent(at) => 1_000 + at,
                Standing::Other => 1_000_000,
            };
            Some((score, order, row))
        })
        .collect();
    // Stable: equal rows keep the server's order.
    kept.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    kept.into_iter().map(|(_, _, row)| row).collect()
}

/// Every value the arrow keys walk over, in the order they are drawn.
fn values(s: &App) -> Vec<String> {
    let mut out = Vec::new();
    if auto_shown(s) {
        out.push(AUTO.to_owned());
    }
    out.extend(ranked(s, catalog_rows(s)).into_iter().map(|row| row.value));
    out
}

fn auto_shown(s: &App) -> bool {
    let pick = &room(s).model;
    let needle = pick.query.text.trim().to_lowercase();
    pick.provider.is_none() && (needle.is_empty() || "auto approved route".contains(&needle))
}

/// Writes the choice to the draft, and to the server when its policy allows it.
fn apply(s: &mut App) {
    let draft = s.session.state.draft.clone();
    if s.session
        .state
        .catalog
        .as_ref()
        .is_some_and(|catalog| catalog.allows(&draft))
    {
        s.session.apply_model(draft);
    }
}

fn choose(s: &mut App, value: &str) {
    let mut selection = helpers::parse_model_value(value);
    selection.account =
        helpers::picked_account(&s.session.state.draft, &room(s).model.accounts, value);
    s.session.state.draft = selection;
    apply(s);
    room_mut(s).model.query.clear();
    close_popup(s);
}

fn choose_account(s: &mut App, provider: &str, account: &str) {
    room_mut(s)
        .model
        .accounts
        .insert(provider.to_owned(), account.to_owned());
    if s.session.state.draft.provider == provider {
        s.session.state.draft.account = (!account.is_empty()).then(|| account.to_owned());
        apply(s);
    }
}

fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let values = values(s);
    if values.is_empty() {
        return false;
    }
    let last = values.len() - 1;
    let at = room(s).model.index.min(last);
    let next = match event.key {
        Key::Down => (at + 1).min(last),
        Key::Up => at.saturating_sub(1),
        Key::Enter => {
            choose(s, &values[at]);
            return true;
        }
        _ => return false,
    };
    room_mut(s).model.index = next;
    tx.scroll_into_view(format!("model-{}", values[next]));
    true
}

fn draft_value(s: &App) -> String {
    let draft = &s.session.state.draft;
    if draft.is_auto() || draft.provider.is_empty() {
        AUTO.to_owned()
    } else {
        format!("{}|{}", draft.provider, draft.model)
    }
}

/// The thinking levels of the picked model, and the one in force.
fn thinking(s: &App) -> (Vec<String>, String) {
    let state = &s.session.state;
    let draft = &state.draft;
    let saved = state.catalog.as_ref().map(|catalog| &catalog.thinking);
    let mut levels = if draft.provider.is_empty() || draft.is_auto() {
        Vec::new()
    } else {
        s.session
            .route_options()
            .thinking_levels(&draft.provider, &draft.model)
    };
    if levels.is_empty()
        && let Some(catalog) = &state.catalog
        && catalog.selection == *draft
    {
        levels = catalog.thinking.levels.clone();
    }
    let now = saved
        .and_then(|info| info.level.clone())
        .filter(|level| levels.contains(level))
        .unwrap_or_default();
    (levels, now)
}

pub fn chip(s: &App, k: &Kit, narrow: bool, layer: &mut Vec<El>) -> El {
    let open = room(s).popup == Some(Popup::Model);
    let draft = &s.session.state.draft;
    let (_, level) = thinking(s);
    let full = route_chip::chip_label(
        &s.session.route_options(),
        draft,
        (!level.is_empty()).then_some(level.as_str()),
    );
    let label = if draft.is_auto() || draft.provider.is_empty() {
        "Auto".to_owned()
    } else {
        helpers::short_model(&draft.model)
    };
    let trigger = Button::new(label)
        .help(format!(
            "Model: {full}. Pick the model for your next message."
        ))
        .variant(ButtonVariant::GhostMuted)
        .trailing(rune::icon(&icons::CHEVRON_DOWN, 14.0).color(k.c.icon_muted))
        .expanded(open)
        .on_press(|s: &mut App| {
            let now = draft_value(s);
            room_mut(s).model.query.clear();
            room_mut(s).model.provider = None;
            let at = values(s).iter().position(|value| *value == now);
            room_mut(s).model.index = at.unwrap_or(0);
            toggle_popup(s, Popup::Model);
        })
        .build(k)
        .key("model-chip")
        .max_w(if narrow { 180.0 } else { 260.0 });
    let mut popover = Popover::new("model-picker")
        .open(open)
        .trigger(trigger)
        .placement(Placement::BottomEnd)
        .width(400.0)
        .label("Model for the next message")
        .on_close(close_popup);
    if open {
        popover = popover.child(panel(s, k));
    }
    popover.build(k, layer)
}

fn panel(s: &App, k: &Kit) -> El {
    let all = catalog_rows(s);
    if all.is_empty() {
        return col()
            .w_full()
            .gap(4.0)
            .child(para(
                "No models are available for your providers.",
                k.ty.ui_medium,
                k.c.text_base,
            ))
            .child(para(
                "Ask the admin to allow more models.",
                k.ty.ui,
                k.c.text_muted,
            ));
    }
    let mut providers: Vec<String> = Vec::new();
    for row in &all {
        if !providers.contains(&row.provider) {
            providers.push(row.provider.clone());
        }
    }
    let now = draft_value(s);
    let mut body = col().w_full().gap(8.0).child(
        TextInput::new(&room(s).model.query)
            .label("Search models")
            .placeholder("Search models")
            .width(None)
            .autofocus()
            .on_edit(|s: &mut App| {
                let model = &mut room_mut(s).model;
                model.index = 0;
                &mut model.query
            })
            .on_key_preview(on_key)
            .build(k)
            .key("model-search"),
    );
    if providers.len() > 1 {
        body = body.child(provider_filter(s, k, &providers));
    }
    let matches = ranked(s, all);
    let mut list = col()
        .key("model-list")
        .role("listbox")
        .label("Models")
        .w_full()
        .max_h(260.0)
        .scroll(rune::ScrollSpec::default())
        .scroll_bar(k);
    let highlighted = room(s).model.index;
    let mut at = 0;
    if auto_shown(s) {
        list = list.child(model_row(
            s,
            k,
            AUTO,
            "Auto",
            "The route your admin approved",
            (now == AUTO, highlighted == 0),
        ));
        at = 1;
    }
    if matches.is_empty() && at == 0 {
        list = list.child(para("No models match.", k.ty.ui, k.c.text_muted).padding(10.0));
    }
    for row in &matches {
        let mut facts = vec![provider_name(s, &row.provider)];
        facts.extend(row.context.clone());
        facts.extend(row.tags.iter().map(|tag| (*tag).to_owned()));
        list = list.child(model_row(
            s,
            k,
            &row.value,
            &row.title,
            &facts.join(" · "),
            (row.value == now, highlighted == at),
        ));
        at += 1;
    }
    body = body.child(list);
    if let Some(accounts) = accounts(s, k) {
        body = body.child(accounts);
    }
    if let Some(levels) = thinking_row(s, k) {
        body = body.child(levels);
    }
    body.child(para(
        "Applies from your next message.",
        k.ty.small,
        k.c.text_faint,
    ))
}

fn provider_filter(s: &App, k: &Kit, providers: &[String]) -> El {
    let picked = room(s).model.provider.clone();
    let mut out = row()
        .w_full()
        .flex_wrap()
        .gap(4.0)
        .role("group")
        .label("Provider");
    let choices = std::iter::once(None).chain(providers.iter().cloned().map(Some));
    for choice in choices {
        let label = choice
            .as_deref()
            .map_or_else(|| "All".to_owned(), |id| provider_name(s, id));
        let on = picked == choice;
        let key = format!("provider-{}", choice.as_deref().unwrap_or("all"));
        out = out.child(
            Button::new(label)
                .variant(if on {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::GhostMuted
                })
                .pressed(on)
                .on_press(move |s: &mut App| {
                    let model = &mut room_mut(s).model;
                    model.provider = choice.clone();
                    model.index = 0;
                })
                .build(k)
                .key(key),
        );
    }
    out
}

fn model_row(
    s: &App,
    k: &Kit,
    value: &str,
    title: &str,
    detail: &str,
    (current, highlighted): (bool, bool),
) -> El {
    let pick = value.to_owned();
    let mut content = row().w_full().items_center().gap(8.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .child(line(title.to_owned(), k.ty.ui, k.c.text_base))
            .child(line(detail.to_owned(), k.ty.small, k.c.text_muted)),
    );
    if current {
        content = content.child(rune::icon(&icons::CHECK, 16.0).color(k.c.text_accent));
    }
    let main = helpers::press_row(k, format!("model-{value}"), highlighted, content)
        .role("option")
        .a11y_selected(current)
        .on_press(move |s: &mut App| choose(s, &pick))
        .grow(1.0)
        .min_w(0.0);
    let mut out = row().w_full().items_center().gap(2.0).child(main);
    if value != AUTO {
        let favorite = s.session.prefs.favorite_models.iter().any(|v| v == value);
        let star = value.to_owned();
        out = out.child(
            IconButton::new(&icons::STAR)
                .label(if favorite {
                    format!("Remove {title} from favorites")
                } else {
                    format!("Add {title} to favorites")
                })
                .pressed(favorite)
                .variant(IconButtonVariant::Ghost)
                .side(28.0)
                .on_press(move |s: &mut App| s.session.toggle_favorite_model(&star))
                .build(k),
        );
    }
    out
}

/// Shown when the member has more than one account with the picked provider.
fn accounts(s: &App, k: &Kit) -> Option<El> {
    let provider = s.session.state.draft.provider.clone();
    let choices = route_chip::picker_accounts(&s.session.route_options(), &provider);
    if choices.is_empty() {
        return None;
    }
    let now = room(s)
        .model
        .accounts
        .get(&provider)
        .cloned()
        .or_else(|| s.session.state.draft.account.clone())
        .unwrap_or_default();
    let mut out = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .role("group")
        .label("Account")
        .child(line("Account", k.ty.ui, k.c.text_muted).pr(4.0));
    for (id, label) in choices {
        let provider = provider.clone();
        let on = now == id;
        out = out.child(
            Button::new(label)
                .variant(if on {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::GhostMuted
                })
                .pressed(on)
                .on_press(move |s: &mut App| choose_account(s, &provider, &id))
                .build(k),
        );
    }
    Some(out)
}

fn thinking_row(s: &App, k: &Kit) -> Option<El> {
    let (levels, now) = thinking(s);
    let segments = route_chip::thinking_segments(&levels, &now);
    if segments.is_empty() {
        return None;
    }
    let labels: Vec<&str> = segments.iter().map(|segment| segment.label).collect();
    let values: Vec<String> = segments
        .iter()
        .map(|segment| segment.value.clone())
        .collect();
    Some(
        col()
            .w_full()
            .gap(4.0)
            .child(line("Thinking", k.ty.ui, k.c.text_muted))
            .child(
                SegmentedControl::new(&labels, segments.iter().position(|segment| segment.active))
                    .label("Thinking")
                    .on_pick(move |s: &mut App, i, _: &mut Tx| {
                        if let Some(value) = values.get(i) {
                            s.session
                                .set_thinking((!value.is_empty()).then(|| value.clone()));
                        }
                    })
                    .build(k),
            ),
    )
}
