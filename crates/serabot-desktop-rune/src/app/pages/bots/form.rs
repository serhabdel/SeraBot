//! One bot's settings, in a dialog: identity, model route, browser profile,
//! memory, skills, collections, abilities, and switching off or deleting.

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, Switch, TextArea, TextInput};
use serabot_desktop::capabilities::{CAPABILITIES, KNOWN_TOOL_PACKS, is_on, uncovered};
use serabot_desktop::route_chip::thinking_segments;
use serabot_desktop::route_editor::{MAX_FALLBACKS, MAX_SWITCHES, RouteCheck};
use serabot_desktop::session::{ImageSlot, RouteChange, Section};
use serabot_desktop::{ApiClient, BotConfigUpdate, DEFAULT_PROFILE, bot_chats, bot_health_view};

use super::dialogs::{choose_picture, error_line, field};
use super::{CollectionRow, load_health, picker};
use crate::app::{App, avatars, widgets};

const MAX_SKILLS: usize = 16;

/// Text being typed in the form. The draft itself lives in `Session`.
#[derive(Default)]
pub(super) struct Edits {
    name: TextEdit,
    description: TextEdit,
    instructions: TextEdit,
    refresh: TextEdit,
    skill_search: TextEdit,
    ability_search: TextEdit,
    skill_id: TextEdit,
    skill_description: TextEdit,
    skill_body: TextEdit,
    pub(super) onboard: TextEdit,
}

#[derive(Clone, Copy)]
enum Collection {
    List,
    Assign { strict: bool },
    Remove,
}

/// Read this member's collections and which of them `bot` may search, after
/// applying `change` to one of them.
fn collections(app: &mut App, bot: &str, id: String, change: Collection) {
    let Some(credentials) = app.session.credentials.clone() else {
        return;
    };
    let bot = bot.to_owned();
    app.ui.bots.collections.start(bot.clone(), move || {
        let client = ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
            .map_err(|error| error.to_string())?;
        match change {
            Collection::List => Ok(()),
            Collection::Assign { strict } => client.assign_bot_collection(&id, &bot, strict),
            Collection::Remove => client.remove_bot_collection(&id, &bot),
        }
        .map_err(|error| error.to_string())?;
        let assignments = client
            .list_bot_collections(&bot)
            .map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        for collection in client.list_collections().map_err(|e| e.to_string())? {
            let assigned = assignments
                .iter()
                .find(|row| row.collection_id == collection.id);
            rows.push(CollectionRow {
                strict: assigned.as_ref().is_some_and(|row| row.strict),
                assigned: assigned.is_some(),
                id: collection.id,
                name: collection.name,
            });
        }
        Ok(rows)
    });
}

/// Start the reads the form needs beyond what opening the settings loads.
pub(super) fn load_extras(app: &mut App, bot: &str) {
    if !app.session.state.bot_chats.contains_key(bot) {
        app.session.load_bot_chats(bot.to_owned());
    }
    collections(app, bot, String::new(), Collection::List);
    load_health(app);
}

fn touched(app: &mut App) {
    app.session.bot_settings.error = None;
    app.session.bot_settings.notice = None;
}

fn heading(k: &Kit, title: &str) -> El {
    el().w_full()
        .pt(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(widgets::section_title(k, title))
}

fn identity(app: &App, k: &Kit, bot: &str) -> El {
    let session = &app.session;
    let settings = &session.bot_settings;
    let draft = &settings.draft;
    let hydrated = settings.hydrated;
    let edits = &app.ui.bots.form;
    let has_picture = session
        .state
        .listed_bots
        .iter()
        .find(|b| b.id == bot)
        .and_then(|b| b.avatar_version.as_deref())
        .is_some_and(|version| !version.starts_with("bundled-"));

    let pick = bot.to_owned();
    let mut picture = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(avatars::bot(app, k, bot, &session.bot_avatar(bot), 48.0))
        .child(
            Button::new("Choose picture")
                .variant(ButtonVariant::Neutral)
                .on_press(move |_: &mut App, tx: &mut Tx| {
                    choose_picture(tx, ImageSlot::Bot(pick.clone()));
                })
                .build(k),
        );
    if has_picture {
        let id = bot.to_owned();
        picture = picture.child(
            Button::new("Remove picture")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut App| s.session.clear_image(ImageSlot::Bot(id.clone())))
                .build(k),
        );
    }

    let mut name = TextInput::new(&edits.name)
        .label("Name")
        .on_edit(|s: &mut App| &mut s.ui.bots.form.name)
        .on_change(|s: &mut App, _: &mut Tx| {
            s.session.bot_settings.draft.display_name = s.ui.bots.form.name.text.clone();
            touched(s);
        })
        .invalid(draft.name_error().is_some());
    let mut description = TextArea::new(&edits.description)
        .auto_grow(2, 4)
        .label("What it's for")
        .placeholder("A short line that explains this bot.")
        .on_edit(|s: &mut App| &mut s.ui.bots.form.description)
        .on_change(|s: &mut App, _: &mut Tx| {
            s.session.bot_settings.draft.description = s.ui.bots.form.description.text.clone();
            touched(s);
        });
    let mut instructions = TextArea::new(&edits.instructions)
        .auto_grow(6, 12)
        .label("How it should behave")
        .placeholder(
            "Its role and rules, in your own words. For example: you book venues, always confirm \
             the date first.",
        )
        .on_edit(|s: &mut App| &mut s.ui.bots.form.instructions)
        .on_change(|s: &mut App, _: &mut Tx| {
            s.session.bot_settings.draft.instructions = s.ui.bots.form.instructions.text.clone();
            touched(s);
        });
    if !hydrated {
        name = name.read_only(true);
        description = description.read_only(true);
        instructions = instructions.read_only(true);
    }

    let mut body = col()
        .key(format!("identity-{bot}-{hydrated}"))
        .w_full()
        .gap(10.0)
        // Seed the fields when the bot's record arrives.
        .on_mount(|s: &mut App, _| {
            let draft = &s.session.bot_settings.draft;
            s.ui.bots.form.name = TextEdit::new(&draft.display_name);
            s.ui.bots.form.description = TextEdit::new(&draft.description);
            s.ui.bots.form.instructions = TextEdit::new(&draft.instructions);
        })
        .child(picture)
        .child(widgets::muted(
            k,
            "The picture is saved as soon as you choose it.",
        ))
        .child(field(k, "Name", name.build(k)));
    if let Some(message) = draft.name_error() {
        body = body.child(error_line(k, &message));
    }
    body = body.child(field(k, "What it's for", description.build(k)));
    let left = serabot_desktop::MAX_BOT_SETTINGS_DESCRIPTION_CHARS as i64
        - draft.description.chars().count() as i64;
    if let Some(message) = draft.description_error() {
        body = body.child(error_line(k, &message));
    } else if left <= 40 {
        body = body.child(widgets::muted(k, &format!("{left} characters left")));
    }
    body = body.child(field(k, "How it should behave", instructions.build(k)));
    if let Some(message) = draft.instructions_error() {
        body = body.child(error_line(k, &message));
    }
    body
}

fn route(app: &App, k: &Kit, over: &mut Vec<El>) -> El {
    let session = &app.session;
    let editor = &session.route_editor;
    let draft = &editor.draft;
    let options = session.route_options();
    // Until the catalog arrives every provider would read "not available".
    let check = if session.state.catalog.is_some() {
        draft.check(&options)
    } else {
        RouteCheck::default()
    };
    let hydrated = editor.hydrated;
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(heading(k, "Model route and failover"));
    if !hydrated {
        body = body.child(widgets::muted(k, "Loading the route\u{2026}"));
    }
    for at in 0..=MAX_FALLBACKS {
        let slot = if at == 0 {
            &draft.primary
        } else {
            &draft.fallbacks[at - 1]
        };
        let title = match at {
            0 => "Primary".to_owned(),
            n => format!("Fallback {n}"),
        };
        let chosen = !slot.is_empty();
        let mut providers = vec![(
            String::new(),
            if at == 0 {
                "Follow my default route"
            } else {
                "No fallback"
            }
            .to_owned(),
        )];
        providers.extend(options.provider_choices().into_iter().map(|p| {
            let label = if p.egress_approved {
                p.label
            } else {
                format!("{} (no data-egress approval)", p.label)
            };
            (p.id, label)
        }));
        let approved: Vec<String> = options
            .provider_choices()
            .into_iter()
            .filter(|p| p.egress_approved)
            .map(|p| p.id)
            .collect();
        body = body.child(picker(
            app,
            k,
            &format!("route-{at}-provider"),
            &format!("{title} provider"),
            providers,
            &slot.provider,
            !hydrated,
            move |s, value| {
                if value.is_empty() || approved.iter().any(|id| id == value) {
                    s.session
                        .route_change(at, RouteChange::Provider(value.to_owned()));
                }
            },
            over,
        ));
        if chosen {
            body = body.child(picker(
                app,
                k,
                &format!("route-{at}-account"),
                &format!("{title} account"),
                options.account_choices(&slot.provider),
                &slot.account,
                !hydrated,
                move |s, value| {
                    s.session
                        .route_change(at, RouteChange::Account(value.to_owned()));
                },
                over,
            ));
            let mut models: Vec<(String, String)> = options
                .model_choices(&slot.provider)
                .into_iter()
                .map(|m| (m.model, m.title))
                .collect();
            if !slot.model.is_empty() && !models.iter().any(|(id, _)| id == &slot.model) {
                models.insert(
                    0,
                    (
                        slot.model.clone(),
                        format!("{} (not in your list)", slot.model),
                    ),
                );
            }
            body = body.child(picker(
                app,
                k,
                &format!("route-{at}-model"),
                &format!("{title} model"),
                models,
                &slot.model,
                !hydrated,
                move |s, value| {
                    s.session
                        .route_change(at, RouteChange::Model(value.to_owned()));
                },
                over,
            ));
            let levels = options.thinking_levels(&slot.provider, &slot.model);
            let segments = thinking_segments(&levels, &slot.thinking);
            if !segments.is_empty() {
                let mut line = row()
                    .w_full()
                    .gap(4.0)
                    .flex_wrap()
                    .items_center()
                    .child(text("Thinking").font(k.ty.ui_medium).color(k.c.text_base));
                for segment in segments {
                    let value = segment.value.clone();
                    line = line.child(
                        Button::new(segment.label)
                            .variant(if segment.active {
                                ButtonVariant::Neutral
                            } else {
                                ButtonVariant::Ghost
                            })
                            .disabled(!hydrated)
                            .on_press(move |s: &mut App| {
                                s.session
                                    .route_change(at, RouteChange::Thinking(value.clone()));
                            })
                            .build(k)
                            .key(format!("think-{at}-{}", segment.value))
                            .a11y_selected(segment.active),
                    );
                }
                body = body.child(line);
            }
            if at > 0 {
                body = body.child(
                    Button::new(format!("Remove fallback {at}"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut App| {
                            s.session
                                .route_change(at, RouteChange::Provider(String::new()));
                        })
                        .build(k),
                );
            }
        }
        if at > 0 && check.needs_consent[at - 1] {
            body = body.child(
                Switch::new(draft.consent[at - 1])
                    .key(format!("consent-{at}"))
                    .label(format!(
                        "If the first route fails, allow sending my prompts to {}.",
                        options.provider_label(&slot.provider)
                    ))
                    .on_toggle(move |s: &mut App| {
                        if let Some(tick) = s.session.route_editor.draft.consent.get_mut(at - 1) {
                            *tick = !*tick;
                        }
                        s.session.route_editor.error = None;
                    })
                    .build(k),
            );
        }
        let error = if at == 0 {
            check.primary.as_deref()
        } else {
            check.fallbacks[at - 1].as_deref()
        };
        if let Some(error) = error {
            body = body.child(error_line(k, error));
        }
    }
    let failover = draft.failover;
    body = body
        .child(
            Switch::new(failover.enabled)
                .key("failover")
                .label("Switch automatically when a route fails")
                .disabled(!hydrated)
                .on_toggle(|s: &mut App| {
                    let policy = &mut s.session.route_editor.draft.failover;
                    policy.enabled = !policy.enabled;
                })
                .build(k),
        )
        .child(
            Switch::new(failover.switch_account_first)
                .key("failover-account")
                .label("Try the provider's other accounts first")
                .disabled(!hydrated || !failover.enabled)
                .on_toggle(|s: &mut App| {
                    let policy = &mut s.session.route_editor.draft.failover;
                    policy.switch_account_first = !policy.switch_account_first;
                })
                .build(k),
        )
        .child(picker(
            app,
            k,
            "route-switches",
            "Most switches per turn",
            (1..=MAX_SWITCHES)
                .map(|n| (n.to_string(), n.to_string()))
                .collect(),
            &failover.max_switches.to_string(),
            !hydrated || !failover.enabled,
            |s, value| {
                if let Ok(count) = value.parse::<u8>() {
                    s.session.route_editor.draft.failover.max_switches =
                        count.clamp(1, MAX_SWITCHES);
                }
            },
            over,
        ));
    let view = session
        .bot_settings
        .bot
        .as_deref()
        .and_then(|id| session.state.bot_details.get(id))
        .and_then(|detail| detail.route.as_ref());
    if let Some(effective) = view.and_then(|v| v.effective.as_ref()) {
        body = body.child(widgets::muted(
            k,
            &format!(
                "Starts on: {}",
                serabot_desktop::route_editor::effective_line(&options, effective)
            ),
        ));
    }
    if let Some(switch) = view.and_then(|v| v.last_switch.as_ref()) {
        body = body.child(widgets::muted(
            k,
            &format!(
                "Last switch: {}",
                serabot_desktop::route_editor::switch_line(&options, switch)
            ),
        ));
    }
    if let Some(error) = &editor.error {
        body = body.child(error_line(k, error));
    }
    if let Some(notice) = &editor.notice {
        body = body.child(widgets::muted(k, notice));
    }
    let dirty = editor.dirty();
    let can_save = hydrated && dirty && !editor.saving && check.is_ok();
    body.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                Button::new(if editor.saving {
                    "Saving\u{2026}"
                } else {
                    "Save route"
                })
                .variant(ButtonVariant::Neutral)
                .disabled(!can_save)
                .on_press(|s: &mut App| s.session.save_bot_route())
                .build(k),
            )
            .child(
                Button::new("Reset")
                    .variant(ButtonVariant::Ghost)
                    .disabled(!dirty || editor.saving)
                    .on_press(|s: &mut App| s.session.reset_route_editor())
                    .build(k),
            ),
    )
    .child(widgets::muted(
        k,
        if dirty {
            "Unsaved route changes. Save route to keep them."
        } else {
            "Applies to the next turn. A turn already running keeps its route."
        },
    ))
}

fn profile(app: &App, k: &Kit, over: &mut Vec<El>) -> El {
    let settings = &app.session.bot_settings;
    let current = if settings.draft.browser_profile.is_empty() {
        DEFAULT_PROFILE
    } else {
        &settings.draft.browser_profile
    };
    let mut options = vec![(DEFAULT_PROFILE.to_owned(), "Default profile".to_owned())];
    options.extend(
        app.session
            .panel
            .profiles
            .iter()
            .filter(|p| !p.is_default && p.id != DEFAULT_PROFILE)
            .map(|p| (p.id.clone(), p.name.clone())),
    );
    col()
        .w_full()
        .gap(6.0)
        .child(heading(k, "Browser"))
        .child(picker(
            app,
            k,
            "bot-profile",
            "Browser profile",
            options,
            current,
            !settings.hydrated,
            |s, value| {
                s.session.bot_settings.draft.browser_profile = if value == DEFAULT_PROFILE {
                    String::new()
                } else {
                    value.to_owned()
                };
                touched(s);
            },
            over,
        ))
        .child(widgets::muted(
            k,
            "Each profile keeps its own logins. Add more on the Browser page.",
        ))
}

fn memory(app: &App, k: &Kit, bot: &str) -> El {
    let current = app
        .session
        .state
        .bot_chats
        .get(bot)
        .map(|list| list.refresh_every_turns);
    let edit = &app.ui.bots.form.refresh;
    let parsed = bot_chats::parse_refresh_turns(&edit.text);
    let invalid = !edit.text.trim().is_empty() && parsed.is_none();
    let id = bot.to_owned();
    let seed = bot.to_owned();
    let mut input = TextInput::new(edit)
        .label("Refresh every (turns)")
        .placeholder(if current.is_none() {
            "Loading\u{2026}"
        } else {
            "40"
        })
        .on_edit(|s: &mut App| &mut s.ui.bots.form.refresh)
        .invalid(invalid);
    if current.is_none() {
        input = input.read_only(true);
    }
    let mut body = col()
        .key(format!("memory-{bot}-{}", current.is_some()))
        .w_full()
        .gap(6.0)
        .on_mount(move |s: &mut App, _| {
            if let Some(list) = s.session.state.bot_chats.get(&seed) {
                s.ui.bots.form.refresh = TextEdit::new(list.refresh_every_turns.to_string());
            }
        })
        .child(heading(k, "Memory"))
        .child(widgets::muted(
            k,
            "Every so many of your messages, this bot summarises the recent turns and saves the \
             lasting facts to its memory, in the background. It covers all of this bot's chats. \
             Default 40.",
        ))
        .child(field(k, "Refresh every (turns)", input.build(k)));
    if invalid {
        body = body.child(error_line(k, "Enter a whole number from 5 to 500."));
    }
    body.child(
        row().child(
            Button::new("Save memory setting")
                .variant(ButtonVariant::Neutral)
                .disabled(parsed.is_none() || parsed == current)
                .on_press(move |s: &mut App| {
                    if let Some(every) =
                        bot_chats::parse_refresh_turns(&s.ui.bots.form.refresh.text)
                    {
                        s.session.set_bot_refresh(id.clone(), every);
                    }
                })
                .build(k),
        ),
    )
}

fn set_skills(app: &mut App, bot: &str, next: Vec<String>) {
    app.session.save_bot_config(
        bot.to_owned(),
        BotConfigUpdate {
            skills: Some(next),
            ..Default::default()
        },
    );
}

fn create_skill(app: &mut App) {
    let edits = &app.ui.bots.form;
    let id = edits.skill_id.text.trim().to_owned();
    if !serabot_desktop::valid_skill_id(&id) {
        return;
    }
    let description = edits.skill_description.text.clone();
    let body = edits.skill_body.text.clone();
    app.session.create_skill(id, description, body);
    app.ui.bots.form.skill_id = TextEdit::new("");
    app.ui.bots.form.skill_description = TextEdit::new("");
    app.ui.bots.form.skill_body = TextEdit::new("");
}

fn skills(app: &App, k: &Kit, bot: &str) -> El {
    let state = &app.session.state;
    let edits = &app.ui.bots.form;
    let attached = state
        .bot_details
        .get(bot)
        .map(|detail| detail.skills.clone())
        .or_else(|| {
            state
                .listed_bots
                .iter()
                .find(|b| b.id == bot)
                .map(|b| b.skills.clone())
        })
        .unwrap_or_default();
    let full = attached.len() >= MAX_SKILLS;
    let mut body = col()
        .w_full()
        .gap(6.0)
        .child(heading(k, &format!("Skills ({})", attached.len())));
    if attached.is_empty() {
        body = body.child(widgets::muted(k, "No skills yet."));
    }
    let mut chips = row().w_full().gap(6.0).flex_wrap();
    for skill in &attached {
        let id = bot.to_owned();
        let next: Vec<String> = attached
            .iter()
            .filter(|s| *s != skill && serabot_desktop::valid_skill_id(s))
            .cloned()
            .collect();
        chips = chips.child(
            Button::new(format!("Remove {skill}"))
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut App| set_skills(s, &id, next.clone()))
                .build(k),
        );
    }
    body = body.child(chips).child(
        TextInput::new(&edits.skill_search)
            .label("Add a skill")
            .placeholder("Add a skill\u{2026}")
            .on_edit(|s: &mut App| &mut s.ui.bots.form.skill_search)
            .build(k),
    );
    let needle = edits.skill_search.text.trim().to_lowercase();
    let addable: Vec<_> = state
        .listed_skills
        .iter()
        .filter(|skill| serabot_desktop::valid_skill_id(&skill.id))
        .filter(|skill| !attached.contains(&skill.id))
        .filter(|skill| {
            needle.is_empty()
                || skill.id.to_lowercase().contains(&needle)
                || skill.name.to_lowercase().contains(&needle)
        })
        .collect();
    if !state.skills_loaded && addable.is_empty() {
        body = body.child(widgets::muted(k, "Loading skills\u{2026}"));
    } else if !needle.is_empty() && addable.is_empty() {
        body = body.child(widgets::muted(k, "No available skills match."));
    }
    let mut list = col()
        .w_full()
        .max_h(180.0)
        .scroll(rune::ScrollSpec::default());
    for skill in &addable {
        let id = bot.to_owned();
        let mut next = attached.clone();
        next.push(skill.id.clone());
        let mut line = col()
            .key(format!("skill-{}", skill.id))
            .w_full()
            .min_h(36.0)
            .justify_center()
            .px(8.0)
            .radius(k.radius.md)
            .label(format!("Add skill {}", skill.name))
            .child(
                text(skill.name.clone())
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .truncate(),
            )
            .child(
                text(skill.description.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate(),
            );
        if !full {
            line = line
                .hover_fill(k.c.hover)
                .on_press(move |s: &mut App| set_skills(s, &id, next.clone()));
        }
        list = list.child(line);
    }
    if !addable.is_empty() {
        body = body.child(list);
    }
    if full {
        body = body.child(widgets::muted(k, "A bot can carry up to 16 skills."));
    }
    let new_id = edits.skill_id.text.trim().to_owned();
    let valid = serabot_desktop::valid_skill_id(&new_id);
    body = body
        .child(
            text("Write a new skill")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(
            TextInput::new(&edits.skill_id)
                .label("Skill name")
                .placeholder("Skill name, like venue-booking")
                .on_edit(|s: &mut App| &mut s.ui.bots.form.skill_id)
                .invalid(!new_id.is_empty() && !valid)
                .build(k),
        );
    if !new_id.is_empty() && !valid {
        body = body.child(error_line(
            k,
            "Use lowercase letters, numbers, and hyphens only (e.g. venue-booking).",
        ));
    }
    body.child(
        TextInput::new(&edits.skill_description)
            .label("What the skill does")
            .placeholder("One line about what it does")
            .on_edit(|s: &mut App| &mut s.ui.bots.form.skill_description)
            .build(k),
    )
    .child(
        TextArea::new(&edits.skill_body)
            .auto_grow(2, 8)
            .label("Skill steps")
            .placeholder("The steps, in your own words (optional)")
            .on_edit(|s: &mut App| &mut s.ui.bots.form.skill_body)
            .build(k),
    )
    .child(
        row().child(
            Button::new("Create skill")
                .variant(ButtonVariant::Neutral)
                .disabled(!valid)
                .on_press(create_skill)
                .build(k),
        ),
    )
}

fn knowledge(app: &App, k: &Kit, bot: &str) -> El {
    let fetch = &app.ui.bots.collections;
    let mut body = col()
        .w_full()
        .gap(6.0)
        .child(heading(k, "Collections"))
        .child(widgets::muted(
            k,
            "Collections group your indexed documents. Assign one to let this bot search it. \
             Strict limits the bot to only its assigned collections.",
        ));
    let mine = fetch.key == bot;
    match mine.then(|| fetch.result()).flatten() {
        Some(Ok(rows)) if rows.is_empty() => {
            body = body.child(widgets::muted(k, "No collections yet."));
        }
        Some(Ok(rows)) => {
            for row_data in rows {
                let (assigned, strict) = (row_data.assigned, row_data.strict);
                let (bot_a, id_a) = (bot.to_owned(), row_data.id.clone());
                let (bot_b, id_b) = (bot.to_owned(), row_data.id.clone());
                body = body.child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_center()
                        .child(
                            text(row_data.name.clone())
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            Switch::new(assigned)
                                .key(format!("assign-{}", row_data.id))
                                .label("Assigned")
                                .on_toggle(move |s: &mut App| {
                                    let change = if assigned {
                                        Collection::Remove
                                    } else {
                                        Collection::Assign { strict: false }
                                    };
                                    collections(s, &bot_a, id_a.clone(), change);
                                })
                                .build(k),
                        )
                        .child(
                            Switch::new(strict)
                                .key(format!("strict-{}", row_data.id))
                                .label("Strict")
                                .disabled(!assigned)
                                .on_toggle(move |s: &mut App| {
                                    let change = Collection::Assign { strict: !strict };
                                    collections(s, &bot_b, id_b.clone(), change);
                                })
                                .build(k),
                        ),
                );
            }
        }
        answer => {
            if let Some(Err(error)) = answer {
                body = body.child(error_line(
                    k,
                    &format!("Collections could not be loaded. {error}"),
                ));
            } else if mine && fetch.pending() {
                body = body.child(widgets::muted(k, "Loading collections\u{2026}"));
                return body;
            }
            let id = bot.to_owned();
            body = body.child(
                row().child(
                    Button::new("Load collections")
                        .variant(ButtonVariant::Neutral)
                        .on_press(move |s: &mut App| {
                            collections(s, &id, String::new(), Collection::List);
                        })
                        .build(k),
                ),
            );
        }
    }
    body
}

fn abilities(app: &App, k: &Kit) -> El {
    let session = &app.session;
    let settings = &session.bot_settings;
    let hydrated = settings.hydrated;
    let tools = &settings.draft.tools;
    let edit = &app.ui.bots.form.ability_search;
    let needle = edit.text.trim().to_lowercase();
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(heading(k, "Abilities"))
        .child(widgets::muted(
            k,
            "Asks before deleting or sending anything.",
        ))
        .child(
            TextInput::new(edit)
                .label("Filter abilities")
                .placeholder("Filter abilities\u{2026}")
                .on_edit(|s: &mut App| &mut s.ui.bots.form.ability_search)
                .build(k),
        );
    let mut group = "";
    for (index, capability) in CAPABILITIES.iter().enumerate() {
        if !needle.is_empty()
            && !capability.label.to_lowercase().contains(&needle)
            && !capability.hint.to_lowercase().contains(&needle)
        {
            continue;
        }
        if capability.group != group {
            group = capability.group;
            body = body.child(text(group).font(k.ty.small_medium).color(k.c.text_muted));
        }
        let on = is_on(capability, tools);
        body = body.child(
            Switch::new(on)
                .key(format!("ability-{index}"))
                .label(capability.label)
                .description(capability.hint)
                .disabled(!hydrated)
                .on_toggle(move |s: &mut App| {
                    let on = CAPABILITIES
                        .get(index)
                        .is_some_and(|c| is_on(c, &s.session.bot_settings.draft.tools));
                    s.session.toggle_draft_capability(index, !on);
                })
                .build(k),
        );
        if let Some(missing) = session.capability_missing(index).filter(|_| on) {
            let page = missing.page;
            body = body.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(format!("Needs {}", missing.name))
                            .font(k.ty.small)
                            .color(k.c.warning.fg),
                    )
                    .child(
                        Button::new(format!("Connect {}", missing.name))
                            .variant(ButtonVariant::Ghost)
                            .on_press(move |s: &mut App| {
                                s.session.open_page(match page {
                                    serabot_desktop::capabilities::MissingPage::Connectors => {
                                        Section::Integrations
                                    }
                                    serabot_desktop::capabilities::MissingPage::Settings => {
                                        Section::Settings
                                    }
                                });
                            })
                            .build(k),
                    ),
            );
        }
    }
    body = body
        .child(
            Switch::new(settings.draft.strict_tools)
                .key("strict-tools")
                .label("Strict tools only")
                .description(
                    "Shared and auto-loaded tools are left out; only listed tools and the packs \
                     enabled below are offered.",
                )
                .disabled(!hydrated)
                .on_toggle(|s: &mut App| {
                    let draft = &mut s.session.bot_settings.draft;
                    draft.strict_tools = !draft.strict_tools;
                    touched(s);
                })
                .build(k),
        )
        .child(
            text("Always-loaded tool packs")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(widgets::muted(
            k,
            "Attach suites to load immediately on every turn for this bot.",
        ));
    let mut packs = row().w_full().gap(6.0).flex_wrap();
    for pack in KNOWN_TOOL_PACKS {
        let active = settings.draft.packs.iter().any(|p| p == pack);
        packs = packs.child(
            Button::new(if active {
                format!("\u{2713} {pack}")
            } else {
                (*pack).to_owned()
            })
            .variant(if active {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Ghost
            })
            .disabled(!hydrated)
            .on_press(move |s: &mut App| {
                let list = &mut s.session.bot_settings.draft.packs;
                if let Some(at) = list.iter().position(|p| p == pack) {
                    list.remove(at);
                } else {
                    list.push((*pack).to_owned());
                }
                touched(s);
            })
            .build(k)
            .key(format!("pack-{pack}"))
            .a11y_selected(active),
        );
    }
    body = body.child(packs);
    let other = uncovered(tools);
    if !other.is_empty() {
        body = body.child(widgets::muted(
            k,
            &format!("Other tools this bot has: {}", other.join(", ")),
        ));
    }
    body
}

fn about(app: &App, k: &Kit, bot: &str) -> El {
    let session = &app.session;
    let summary = session.state.listed_bots.iter().find(|b| b.id == bot);
    let enabled = summary.is_some_and(|b| b.enabled);
    let live = summary.is_some_and(|b| b.live);
    let role = summary.map(|b| b.role.clone()).unwrap_or_default();
    let line = |label: &str, value: String| {
        row()
            .w_full()
            .gap(12.0)
            .child(el().w(120.0).child(widgets::muted(k, label)))
            .child(
                text(value)
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
    };
    let mut body = col()
        .w_full()
        .gap(6.0)
        .child(heading(k, "About this bot"))
        .child(line("Id", bot.to_owned()))
        .child(line(
            "Status",
            if !enabled {
                "Switched off"
            } else if live {
                "Running"
            } else {
                "Waiting for a server restart"
            }
            .to_owned(),
        ));
    if let Some(detail) = session.state.bot_details.get(bot) {
        body = body
            .child(line("Provider", detail.provider.clone()))
            .child(line("Model in use", detail.model.clone()));
        if let Some(provider) = &detail.fallback_provider {
            body = body.child(line(
                "Backup",
                format!(
                    "{provider} \u{b7} {}",
                    detail.fallback_model.clone().unwrap_or_default()
                ),
            ));
        }
        if !detail.routing_classes.is_empty() {
            body = body.child(line("Routing", detail.routing_classes.join(", ")));
        }
        body = body
            .child(line("Memories", detail.memory_count.to_string()))
            .child(line("Files made", detail.artifact_count.to_string()));
    }
    let health = app.ui.bots.health.result().and_then(Result::ok);
    if let Some(entry) = health
        .as_ref()
        .and_then(|report| report.bots.iter().find(|e| e.bot == bot))
    {
        body = body.child(line(
            "Last 7 days",
            format!(
                "{} turns, {} succeeded, typical {}, slowest 5% {}",
                entry.turns,
                bot_health_view::success_label(entry.success_percent),
                bot_health_view::human_duration(entry.avg_ms),
                bot_health_view::human_duration(entry.p95_ms),
            ),
        ));
        let tool = bot_health_view::top_tool_label(entry);
        if !tool.is_empty() {
            body = body.child(line("Failing most", tool));
        }
        if entry.needs_attention {
            body = body.child(line(
                "Needs attention",
                entry.reason.clone().unwrap_or_default(),
            ));
        }
    }
    let mut links = row().w_full().gap(8.0).flex_wrap();
    if !enabled && role != "orchestrator" {
        let id = bot.to_owned();
        links = links.child(
            Button::new("Finish setting up")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut App| s.session.open_onboarding(id.clone()))
                .build(k),
        );
    }
    links = links
        .child(
            Button::new("Open memory")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| {
                    s.session.open_page(Section::Memory);
                    s.session.request_close_bot_settings();
                })
                .build(k),
        )
        .child(
            Button::new("Open the library")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| {
                    s.session.open_page(Section::Library);
                    s.session.request_close_bot_settings();
                })
                .build(k),
        );
    body = body.child(links);
    if serabot_desktop::can_remove_bot(bot, &role) {
        let busy = session.bot_settings.lifecycle_busy;
        let toggle = bot.to_owned();
        let delete = bot.to_owned();
        body = body.child(heading(k, "Switch off or delete")).child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    Button::new(if enabled { "Switch off" } else { "Switch on" })
                        .variant(ButtonVariant::Neutral)
                        .disabled(busy)
                        .on_press(move |s: &mut App| {
                            s.session.set_bot_enabled(toggle.clone(), !enabled);
                        })
                        .build(k),
                )
                .child(
                    Button::new("Delete bot")
                        .variant(ButtonVariant::Ghost)
                        .disabled(busy)
                        .on_press(move |s: &mut App| s.session.ask_delete_bot(delete.clone()))
                        .build(k),
                ),
        );
    }
    body
}

/// Delete is confirmed wherever it was asked for.
fn delete_dialog(app: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some(id) = app.session.bot_settings.confirm_delete.as_deref() else {
        return;
    };
    let name = app.session.bot_display_name(id);
    Dialog::alert("delete-bot", format!("Delete {name}?"))
        .child(widgets::muted(k, "Its chats and memories go too."))
        .footer(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new("Keep")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.session.cancel_delete_bot())
                        .build(k),
                )
                .child(
                    Button::new("Delete")
                        .variant(ButtonVariant::Danger)
                        .disabled(app.session.bot_settings.lifecycle_busy)
                        .on_press(|s: &mut App| s.session.confirm_delete_bot())
                        .build(k),
                ),
        )
        .open(true)
        .on_close(|s: &mut App| s.session.cancel_delete_bot())
        .build(k, layer);
}

pub(super) fn settings_dialog(app: &App, k: &Kit, layer: &mut Vec<El>) {
    let session = &app.session;
    let settings = &session.bot_settings;
    // A group's settings (no bot) belong to the chat page.
    let Some(bot) = settings.bot.clone().filter(|_| settings.open) else {
        delete_dialog(app, k, layer);
        return;
    };
    let mut over = Vec::new();
    let mut body = col().w_full().gap(10.0);
    if !settings.hydrated {
        body = body.child(widgets::muted(k, "Loading bot settings\u{2026}"));
    }
    body = body
        .child(identity(app, k, &bot))
        .child(route(app, k, &mut over))
        .child(profile(app, k, &mut over))
        .child(memory(app, k, &bot))
        .child(skills(app, k, &bot))
        .child(knowledge(app, k, &bot))
        .child(abilities(app, k))
        .child(about(app, k, &bot));
    let can_save = settings.hydrated
        && settings.dirty()
        && !settings.saving
        && settings.draft.first_error().is_none();
    let status = match (&settings.error, &settings.notice) {
        (Some(error), _) => error_line(k, error),
        (None, Some(notice)) => widgets::muted(k, notice),
        _ => el(),
    };
    let foot = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(status.grow(1.0).min_w(0.0))
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.session.cancel_bot_settings())
                .build(k),
        )
        .child(
            Button::new(if settings.saving {
                "Saving\u{2026}"
            } else {
                "Save"
            })
            .variant(ButtonVariant::Submit)
            .disabled(!can_save)
            .on_press(|s: &mut App| s.session.save_bot_settings())
            .build(k),
        );
    Dialog::new("bot-settings", session.bot_display_name(&bot))
        .child(body)
        .footer(foot)
        .width(640.0)
        .body_scrollable(true)
        .open(true)
        .on_close(|s: &mut App| s.session.request_close_bot_settings())
        .build(k, layer);
    layer.extend(over);

    if settings.confirm_close {
        Dialog::alert("save-bot", "Save changes?")
            .child(widgets::muted(
                k,
                "You changed this bot. Save before closing?",
            ))
            .footer(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new("Keep editing")
                            .variant(ButtonVariant::Ghost)
                            .on_press(|s: &mut App| s.session.keep_editing_bot_settings())
                            .build(k),
                    )
                    .child(
                        Button::new("Discard")
                            .variant(ButtonVariant::Neutral)
                            .on_press(|s: &mut App| s.session.cancel_bot_settings())
                            .build(k),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Submit)
                            .on_press(|s: &mut App| s.session.save_and_close_bot_settings())
                            .build(k),
                    ),
            )
            .open(true)
            .on_close(|s: &mut App| s.session.keep_editing_bot_settings())
            .build(k, layer);
    }
    delete_dialog(app, k, layer);
}

/// A filled-in settings form for scenes.
pub(super) fn scene_settings(app: &mut App) {
    let session = &mut app.session;
    session.bot_settings.open = true;
    session.bot_settings.bot = Some("researcher".into());
    session.bot_settings.hydrated = true;
    session.bot_settings.draft.display_name = "Researcher".into();
    session.bot_settings.draft.description = "Finds and checks sources.".into();
    session.bot_settings.draft.instructions =
        "Name your sources. Say so when you are not sure.".into();
    session.bot_settings.original = session.bot_settings.draft.clone();
    app.ui.bots.collections.set(
        "researcher",
        Ok(vec![CollectionRow {
            id: "c1".into(),
            name: "Venue notes".into(),
            assigned: true,
            strict: false,
        }]),
    );
}
