//! The default model for new chats and each bot's route with fallbacks.

use rune::{El, col, el, row};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, Checkbox, Kit, SegmentedControl, Skeleton, Switch,
};
use serabot_desktop::Selection;
use serabot_desktop::route_editor::{self, MAX_FALLBACKS, MAX_SWITCHES, RouteCheck, RouteSlot};
use serabot_desktop::session::RouteChange;
use serabot_desktop::{CatalogEntry, provider_view, route_chip};

use super::{human_model, human_provider, pick};
use crate::app::pages::integrations::parts;
use crate::app::{App, widgets};

const AUTO: &str = "auto";

fn value_of(selection: &Selection) -> String {
    if selection.is_auto() {
        AUTO.to_owned()
    } else {
        format!("{}|{}", selection.provider, selection.model)
    }
}

fn parse(raw: &str) -> Selection {
    match raw.split_once('|') {
        Some((provider, model)) if provider != AUTO => Selection {
            provider: provider.to_owned(),
            model: model.to_owned(),
            account: None,
        },
        _ => Selection::auto(),
    }
}

/// Picker rows: the server's entries, or the plain model lists without them.
fn rows(app: &App) -> Vec<provider_view::PickerRow> {
    let Some(catalog) = &app.session.state.catalog else {
        return Vec::new();
    };
    if !catalog.entries.is_empty() {
        return provider_view::picker_rows(&catalog.entries, human_model);
    }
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
    provider_view::picker_rows(&plain, human_model)
}

/// Put `selection` in the draft and apply it when the catalog allows it.
fn choose(app: &mut App, selection: Selection) {
    app.session.state.draft = selection.clone();
    let allowed = app
        .session
        .state
        .catalog
        .as_ref()
        .is_some_and(|catalog| catalog.allows(&selection));
    if allowed {
        app.session.apply_model(selection);
    }
}

pub fn default_model(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut body = vec![
        widgets::section_title(k, "Default for new chats"),
        parts::note(
            k,
            "Applies from the next message. A running reply keeps the route it started with.",
        ),
    ];
    let Some(catalog) = &s.session.state.catalog else {
        body.push(Skeleton::new().height(36.0).build(k));
        return widgets::panel(k, body);
    };
    let rows = rows(s);
    if rows.is_empty() {
        body.push(parts::note(
            k,
            "No model to pick yet. Connect a provider below.",
        ));
        return widgets::panel(k, body);
    }
    let favourites = &s.session.prefs.favorite_models;
    let mut options = vec![(AUTO.to_owned(), "Auto · approved route".to_owned())];
    let mut sorted: Vec<&provider_view::PickerRow> = rows.iter().collect();
    sorted.sort_by_key(|row| !favourites.contains(&row.value));
    for row in sorted {
        let mut label = format!("{} · {}", row.title, human_provider(&row.provider));
        if favourites.contains(&row.value) {
            label.push_str(" (favourite)");
        }
        options.push((row.value.clone(), label));
    }
    let draft = s.session.state.draft.clone();
    let value = value_of(&draft);
    let mut line = row()
        .w_full()
        .gap(12.0)
        .items_end()
        .child(el().grow(1.0).min_w(0.0).child(pick(
            s,
            k,
            "default-model".to_owned(),
            "Model",
            options,
            &value,
            false,
            |a, _, id| {
                let mut next = parse(id);
                if !next.is_auto() && a.session.state.draft.provider == next.provider {
                    next.account = a.session.state.draft.account.clone();
                }
                choose(a, next);
            },
            layer,
        )));
    if !draft.is_auto() {
        let favourite = favourites.contains(&value);
        let target = value.clone();
        line = line.child(parts::button(
            k,
            "favourite-model",
            if favourite {
                "Remove favourite"
            } else {
                "Add to favourites"
            },
            move |a, _| a.session.toggle_favorite_model(&target),
        ));
    }
    body.push(line);

    let options = s.session.route_options();
    if !draft.is_auto() {
        let accounts = route_chip::picker_accounts(&options, &draft.provider);
        if !accounts.is_empty() {
            let current = draft.account.clone().unwrap_or_default();
            body.push(pick(
                s,
                k,
                "default-account".to_owned(),
                "Account",
                accounts,
                &current,
                false,
                |a, _, id| {
                    let mut next = a.session.state.draft.clone();
                    next.account = (!id.is_empty()).then(|| id.to_owned());
                    choose(a, next);
                },
                layer,
            ));
        }
    }

    // Levels of the drafted model at once; the saved ones when unchanged.
    let changed =
        value != value_of(&catalog.selection) || draft.account != catalog.selection.account;
    let drafted = if !draft.provider.is_empty() && !draft.model.is_empty() {
        options.thinking_levels(&draft.provider, &draft.model)
    } else {
        Vec::new()
    };
    let levels = if !drafted.is_empty() {
        drafted
    } else if !changed {
        catalog.thinking.levels.clone()
    } else {
        Vec::new()
    };
    let level = catalog.thinking.level.clone().unwrap_or_default();
    let segments = route_chip::thinking_segments(&levels, &level);
    if !segments.is_empty() {
        let labels: Vec<&str> = segments.iter().map(|segment| segment.label).collect();
        let active = segments.iter().position(|segment| segment.active);
        let values: Vec<String> = segments
            .iter()
            .map(|segment| segment.value.clone())
            .collect();
        body.push(parts::labelled(
            k,
            "Thinking",
            SegmentedControl::new(&labels, active)
                .key("default-thinking")
                .label("Thinking level")
                .fit()
                .on_pick(move |a: &mut App, index, _| {
                    let level = values.get(index).filter(|v| !v.is_empty()).cloned();
                    a.session.set_thinking(level);
                })
                .build(k),
        ));
    }

    if !draft.is_auto() && !catalog.allows(&draft) {
        body.push(parts::warning(
            k,
            "This model is not approved yet. Choose an approved provider and model.",
        ));
    }
    let saved = if catalog.selection.is_auto() {
        "Auto-routing across approved models".to_owned()
    } else {
        format!(
            "Using {} via {}",
            human_model(&catalog.selection.model),
            human_provider(&catalog.selection.provider)
        )
    };
    body.push(parts::note(k, &saved));
    widgets::panel(k, body)
}

pub fn bot_routing(s: &App, k: &Kit, layer: &mut Vec<El>) -> Option<El> {
    let session = &s.session;
    let enabled: Vec<_> = session
        .state
        .listed_bots
        .iter()
        .filter(|bot| bot.enabled)
        .collect();
    let first = enabled.first()?.id.clone();
    let editor = &session.route_editor;
    let selected = editor
        .bot
        .clone()
        .filter(|id| enabled.iter().any(|bot| &bot.id == id))
        .unwrap_or_else(|| first.clone());
    let name = session.bot_display_name(&selected);
    let hydrated = editor.hydrated && editor.bot.as_deref() == Some(selected.as_str());
    let can_write = session.can_admin();

    let bots: Vec<(String, String)> = enabled
        .iter()
        .map(|bot| (bot.id.clone(), session.bot_display_name(&bot.id)))
        .collect();
    let settings_bot = selected.clone();
    let mut body = vec![
        widgets::section_title(k, "Bot routing and fallbacks"),
        parts::note(
            k,
            "Pick a bot to set its primary model, its fallbacks and how it switches by itself.",
        ),
        row()
            .w_full()
            .gap(12.0)
            .items_end()
            .child(el().grow(1.0).min_w(0.0).child(pick(
                s,
                k,
                "route-bot".to_owned(),
                "Bot",
                bots,
                &selected,
                false,
                |a, _, id| a.session.select_route_bot(id),
                layer,
            )))
            .child(parts::button(
                k,
                "bot-settings",
                "Bot settings",
                move |a, _| {
                    a.session.open_bot_settings(settings_bot.clone());
                },
            )),
    ];
    let need_select = editor
        .bot
        .as_ref()
        .is_none_or(|current| !enabled.iter().any(|bot| &bot.id == current));
    let wrap = |body: Vec<El>| {
        let first = first.clone();
        let mut panel = widgets::panel(k, body);
        if need_select {
            panel = col()
                .key("route-select")
                .w_full()
                .on_mount(move |a: &mut App, _| a.session.select_route_bot(&first))
                .child(panel);
        }
        panel
    };

    if !hydrated {
        body.push(parts::note(k, &format!("Loading the route for {name}.")).role("status"));
        body.push(Skeleton::new().height(96.0).build(k));
        return Some(wrap(body));
    }

    let options = session.route_options();
    let draft = &editor.draft;
    let check = if session.state.catalog.is_some() {
        draft.check(&options)
    } else {
        RouteCheck::default()
    };
    let detail = session
        .state
        .bot_details
        .get(&selected)
        .and_then(|detail| detail.route.as_ref());
    if let Some(effective) = detail.and_then(|view| view.effective.as_ref()) {
        body.push(parts::note(
            k,
            &format!(
                "Starts on: {}",
                route_editor::effective_line(&options, effective)
            ),
        ));
    }

    let fallbacks: Vec<usize> = (1..=MAX_FALLBACKS)
        .filter(|row| !draft.fallbacks[row - 1].is_empty() || check.fallbacks[row - 1].is_some())
        .collect();
    let chain = std::iter::once(if draft.primary.is_empty() {
        "Global default".to_owned()
    } else {
        human_model(&draft.primary.model)
    })
    .chain(fallbacks.iter().map(|row| {
        let slot = &draft.fallbacks[row - 1];
        if slot.model.is_empty() {
            "Select model".to_owned()
        } else {
            human_model(&slot.model)
        }
    }))
    .collect::<Vec<_>>()
    .join(", then ");
    body.push(parts::body(k, &format!("Route: {chain}")));

    body.push(slot(
        s,
        k,
        0,
        &draft.primary,
        check.primary.as_deref(),
        false,
        false,
        layer,
    ));
    let first_approved = options
        .provider_choices()
        .into_iter()
        .find(|provider| provider.egress_approved)
        .map(|provider| provider.id);
    let mut head = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(el().grow(1.0).child(parts::body(
            k,
            &format!("Fallbacks ({} of {MAX_FALLBACKS})", fallbacks.len()),
        )));
    if can_write
        && fallbacks.len() < MAX_FALLBACKS
        && let Some(provider) = first_approved
    {
        let next = fallbacks.len() + 1;
        head = head.child(parts::button(
            k,
            "add-fallback",
            "Add fallback",
            move |a, _| {
                a.session
                    .route_change(next, RouteChange::Provider(provider.clone()));
            },
        ));
    }
    body.push(head);
    if fallbacks.is_empty() {
        body.push(parts::note(
            k,
            "No fallbacks yet. Add one to try another model or provider if the primary fails.",
        ));
    }
    for (index, row_index) in fallbacks.iter().copied().enumerate() {
        body.push(slot(
            s,
            k,
            row_index,
            &draft.fallbacks[row_index - 1],
            check.fallbacks[row_index - 1].as_deref(),
            index > 0,
            index + 1 < fallbacks.len(),
            layer,
        ));
        if check.needs_consent[row_index - 1] {
            let at = row_index - 1;
            body.push(
                Checkbox::new(draft.consent[at])
                    .label("Send prompts to this provider when the primary fails.")
                    .on_toggle(move |a: &mut App| {
                        if let Some(consent) = a.session.route_editor.draft.consent.get_mut(at) {
                            *consent = !*consent;
                        }
                        touched(a);
                    })
                    .build(k),
            );
        }
    }

    let failover = draft.failover;
    body.push(toggle(
        k,
        "failover-on",
        "Switch automatically",
        failover.enabled,
        |a| {
            let on = &mut a.session.route_editor.draft.failover.enabled;
            *on = !*on;
            touched(a);
        },
    ));
    if failover.enabled {
        body.push(toggle(
            k,
            "failover-accounts",
            "Try other accounts first",
            failover.switch_account_first,
            |a| {
                let on = &mut a.session.route_editor.draft.failover.switch_account_first;
                *on = !*on;
                touched(a);
            },
        ));
        let counts = (1..=MAX_SWITCHES)
            .map(|count| (count.to_string(), count.to_string()))
            .collect();
        body.push(el().w(200.0).child(pick(
            s,
            k,
            "max-switches".to_owned(),
            "Max switches",
            counts,
            &failover.max_switches.to_string(),
            !can_write,
            |a, _, id| {
                if let Ok(count) = id.parse::<u8>() {
                    a.session.route_editor.draft.failover.max_switches =
                        count.clamp(1, MAX_SWITCHES);
                    touched(a);
                }
            },
            layer,
        )));
    }
    if let Some(switch) = detail.and_then(|view| view.last_switch.as_ref()) {
        body.push(parts::note(
            k,
            &format!(
                "Last automatic switch: {}",
                route_editor::switch_line(&options, switch)
            ),
        ));
    }
    if let Some(message) = &check.general {
        body.push(parts::error(k, message));
    }
    if let Some(message) = &editor.error {
        body.push(parts::error(k, message));
    }
    if let Some(message) = &editor.notice {
        body.push(parts::note(k, message).role("status"));
    }
    let dirty = editor.dirty();
    let saving = editor.saving;
    let status = if dirty {
        Badge::new("Unsaved changes")
            .variant(BadgeVariant::Warning)
            .build(k)
    } else {
        parts::note(
            k,
            "Applies to the next turn. A turn already running keeps its route.",
        )
    };
    body.push(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(el().grow(1.0).min_w(0.0).child(status))
            .child(parts::styled(
                k,
                "route-reset",
                "Reset",
                ButtonVariant::Ghost,
                !dirty || saving,
                |a, _| a.session.reset_route_editor(),
            ))
            .child(parts::styled(
                k,
                "route-save",
                if saving { "Saving" } else { "Save route" },
                if dirty {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Neutral
                },
                !(can_write && dirty && !saving && check.is_ok()),
                |a, _| a.session.save_bot_route(),
            )),
    );
    Some(wrap(body))
}

/// An edit to the route draft clears the last answer.
fn touched(app: &mut App) {
    app.session.route_editor.error = None;
    app.session.route_editor.notice = None;
}

fn toggle(k: &Kit, key: &str, label: &str, on: bool, flip: fn(&mut App)) -> El {
    row()
        .w_full()
        .gap(8.0)
        .items_center()
        .min_h(36.0)
        .child(
            Switch::new(on)
                .key(key.to_owned())
                .label(label.to_owned())
                .hide_label()
                .on_toggle(move |a: &mut App| flip(a))
                .build(k),
        )
        .child(parts::body(k, label))
}

#[allow(clippy::too_many_arguments)]
fn slot(
    s: &App,
    k: &Kit,
    at: usize,
    value: &RouteSlot,
    error: Option<&str>,
    can_up: bool,
    can_down: bool,
    layer: &mut Vec<El>,
) -> El {
    let session = &s.session;
    let options = session.route_options();
    let can_write = session.can_admin();
    let chosen = !value.is_empty();
    let title = match at {
        0 => "Primary model",
        1 => "Fallback 1",
        _ => "Fallback 2",
    };
    let mut head = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(el().grow(1.0).child(widgets::section_title(k, title)));
    if at > 0 {
        let index = at - 1;
        head = head
            .child(parts::icon_button(
                k,
                &format!("route-up-{at}"),
                &crate::app::icons::CHEVRON_UP,
                &format!("Move {title} up"),
                !can_write || !can_up,
                move |a, _| {
                    if index > 0 {
                        a.session.swap_route_fallbacks(index - 1, index);
                    }
                },
            ))
            .child(parts::icon_button(
                k,
                &format!("route-down-{at}"),
                &crate::app::icons::CHEVRON_DOWN,
                &format!("Move {title} down"),
                !can_write || !can_down,
                move |a, _| a.session.swap_route_fallbacks(index, index + 1),
            ))
            .child(parts::icon_button(
                k,
                &format!("route-remove-{at}"),
                &crate::app::icons::X,
                &format!("Remove {title}"),
                !can_write,
                move |a, _| a.session.remove_route_fallback(index),
            ));
    }
    let mut providers: Vec<(String, String)> = vec![(
        String::new(),
        if at == 0 {
            "Inherit the global default".to_owned()
        } else {
            "Choose a provider".to_owned()
        },
    )];
    providers.extend(options.provider_choices().into_iter().map(|choice| {
        let label = if choice.egress_approved {
            choice.label
        } else {
            format!("{} (no data-egress approval)", choice.label)
        };
        (choice.id, label)
    }));
    let mut fields = row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(el().grow(1.0).min_w(0.0).child(pick(
            s,
            k,
            format!("route-{at}-provider"),
            "Provider",
            providers,
            &value.provider,
            !can_write,
            move |a, _, id| {
                a.session
                    .route_change(at, RouteChange::Provider(id.to_owned()));
            },
            layer,
        )));
    if chosen {
        let models: Vec<(String, String)> = options
            .model_choices(&value.provider)
            .into_iter()
            .map(|choice| (choice.model, choice.title))
            .collect();
        fields = fields
            .child(el().grow(1.0).min_w(0.0).child(pick(
                s,
                k,
                format!("route-{at}-account"),
                "Account",
                options.account_choices(&value.provider),
                &value.account,
                !can_write,
                move |a, _, id| {
                    a.session
                        .route_change(at, RouteChange::Account(id.to_owned()));
                },
                layer,
            )))
            .child(el().grow(1.0).min_w(0.0).child(pick(
                s,
                k,
                format!("route-{at}-model"),
                "Model",
                models,
                &value.model,
                !can_write,
                move |a, _, id| {
                    a.session
                        .route_change(at, RouteChange::Model(id.to_owned()));
                },
                layer,
            )));
    }
    let mut body = col().w_full().gap(8.0).child(head).child(fields);
    let levels = if chosen {
        options.thinking_levels(&value.provider, &value.model)
    } else {
        Vec::new()
    };
    let segments = route_chip::thinking_segments(&levels, &value.thinking);
    if !segments.is_empty() {
        let labels: Vec<&str> = segments.iter().map(|segment| segment.label).collect();
        let active = segments.iter().position(|segment| segment.active);
        let values: Vec<String> = segments
            .iter()
            .map(|segment| segment.value.clone())
            .collect();
        body = body.child(parts::labelled(
            k,
            "Thinking",
            SegmentedControl::new(&labels, active)
                .key(format!("route-{at}-thinking"))
                .label(format!("Thinking level for {title}"))
                .fit()
                .on_pick(move |a: &mut App, index, _| {
                    if let Some(level) = values.get(index) {
                        a.session
                            .route_change(at, RouteChange::Thinking(level.clone()));
                    }
                })
                .build(k),
        ));
    }
    if let Some(message) = error {
        body = body.child(parts::error(k, message));
    }
    body
}
