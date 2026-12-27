//! New conversation, new bot, new group, meet your team, and the first-chat
//! interview of a new bot.

use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Dialog, Kit, TextArea, TextInput};
use serabot_desktop::ConversationKind;
use serabot_desktop::session::ImageSlot;
use serabot_desktop::state::{meet_order, shipped_label};

use super::picker;
use crate::app::{App, avatars, widgets};

#[allow(clippy::large_enum_variant)] // one dialog open at a time; boxing the Group variant would noise up 18 match sites
pub(super) enum Dialogs {
    Chat {
        name: TextEdit,
        id: TextEdit,
        /// The id follows the name until someone types in it.
        auto: bool,
    },
    Bot {
        name: TextEdit,
    },
    Group {
        name: TextEdit,
        description: TextEdit,
        rules: TextEdit,
        search: TextEdit,
    },
    Team {
        search: TextEdit,
    },
}

/// A valid conversation id made from a name: lowercase, starting with a
/// letter, single dashes, at most 32 characters.
fn slugify_title(title: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in title.chars().map(|c| c.to_ascii_lowercase()) {
        if out.is_empty() {
            if c.is_ascii_lowercase() {
                out.push(c);
            }
            continue;
        }
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn open_new_chat(app: &mut App, kind: Option<ConversationKind>) {
    app.ui.bots.menu = None;
    app.session.fleet.conv_kind = kind.unwrap_or(ConversationKind::Direct);
    app.session.fleet.conv_parent.clear();
    app.session.fleet.conv_title.clear();
    app.session.fleet.conv_slug.clear();
    app.ui.bots.dialog = Some(Dialogs::Chat {
        name: TextEdit::new(""),
        id: TextEdit::new(""),
        auto: true,
    });
}

pub fn open_new_bot(app: &mut App) {
    app.ui.bots.menu = None;
    app.ui.bots.dialog = Some(Dialogs::Bot {
        name: TextEdit::new(&app.session.new_bot.name),
    });
}

pub fn open_new_group(app: &mut App) {
    app.ui.bots.menu = None;
    let draft = &app.session.new_group;
    app.ui.bots.dialog = Some(Dialogs::Group {
        name: TextEdit::new(&draft.name),
        description: TextEdit::new(&draft.description),
        rules: TextEdit::new(&draft.rules),
        search: TextEdit::new(""),
    });
}

pub(super) fn open_team(app: &mut App) {
    app.ui.bots.menu = None;
    app.session.open_meet_team();
    app.ui.bots.dialog = Some(Dialogs::Team {
        search: TextEdit::new(""),
    });
}

fn close(app: &mut App) {
    app.ui.bots.dialog = None;
}

/// Pick a picture (PNG, JPEG or WebP up to 1 MB) and hand it to the session.
pub(super) fn choose_picture(tx: &mut Tx, slot: ImageSlot) {
    let mut options =
        rune::FileDialogOptions::new().filter("Images", &["png", "jpg", "jpeg", "webp"]);
    options.title = "Choose a picture".into();
    tx.open_file(options, move |s: &mut App, answer, _| {
        let Ok(Some(path)) = answer else { return };
        let limit = serabot_desktop::MAX_AVATAR_UPLOAD_BYTES as u64;
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > limit) {
            s.session.push_toast(
                serabot_desktop::session::ToastTone::Error,
                "Image must be 1 MB or smaller.",
            );
            return;
        }
        match std::fs::read(&path) {
            Ok(bytes) => s.session.pick_image(slot.clone(), bytes),
            Err(_) => s.session.push_toast(
                serabot_desktop::session::ToastTone::Error,
                "That file could not be read. Choose another one.",
            ),
        }
    });
}

pub(super) fn field(k: &Kit, label: &str, input: El) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(
            text(label.to_owned())
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(input)
}

pub(super) fn error_line(k: &Kit, message: &str) -> El {
    el().w_full().role("alert").child(
        text(message.to_owned())
            .font(k.ty.ui)
            .color(k.c.danger.fg)
            .wrap(),
    )
}

fn footer(k: &Kit, primary: &str, disabled: bool, run: fn(&mut App)) -> El {
    row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(close)
                .build(k),
        )
        .child(
            Button::new(primary)
                .variant(ButtonVariant::Submit)
                .disabled(disabled)
                .on_press(run)
                .build(k),
        )
}

fn chat_slug(app: &App) -> Option<String> {
    match &app.ui.bots.dialog {
        Some(Dialogs::Chat { id, .. }) => Some(id.text.trim().to_owned()),
        _ => None,
    }
}

fn create_chat(app: &mut App) {
    let Some(slug) = chat_slug(app) else { return };
    if !serabot_desktop::valid_slug(&slug) {
        return;
    }
    let fleet = &app.session.fleet;
    let kind = fleet.conv_kind;
    let parent = (!fleet.conv_parent.is_empty()).then(|| fleet.conv_parent.clone());
    let title = fleet.conv_title.clone();
    app.session.create_conversation(kind, slug, parent, title);
    close(app);
}

fn new_chat(app: &App, k: &Kit, name: &TextEdit, id: &TextEdit, over: &mut Vec<El>) -> (El, El) {
    let fleet = &app.session.fleet;
    let kind = fleet.conv_kind;
    let kinds = ConversationKind::ALL
        .iter()
        .map(|kind| (kind.as_str().to_owned(), kind.label().to_owned()))
        .collect();
    let kind_picker = picker(
        app,
        k,
        "new-chat-kind",
        "Kind",
        kinds,
        kind.as_str(),
        false,
        |s, value| {
            if let Some(kind) = ConversationKind::ALL.iter().find(|k| k.as_str() == value) {
                s.session.fleet.conv_kind = *kind;
                s.session.fleet.conv_parent.clear();
            }
        },
        over,
    );
    let mut body = col().w_full().gap(12.0).child(kind_picker).child(field(
        k,
        "Name",
        TextInput::new(name)
            .placeholder("For example Finance")
            .label("Name")
            .on_edit(|s: &mut App| match &mut s.ui.bots.dialog {
                Some(Dialogs::Chat { name, .. }) => name,
                _ => &mut s.ui.bots.search,
            })
            .on_change(|s: &mut App, _: &mut Tx| {
                if let Some(Dialogs::Chat { name, id, auto }) = &mut s.ui.bots.dialog {
                    s.session.fleet.conv_title = name.text.clone();
                    if *auto || id.text.is_empty() {
                        *id = TextEdit::new(slugify_title(&name.text));
                        *auto = true;
                    }
                }
            })
            .on_submit(|s: &mut App, _: &mut Tx| create_chat(s))
            .build(k),
    ));
    let slug = id.text.trim().to_owned();
    let invalid = !slug.is_empty() && !serabot_desktop::valid_slug(&slug);
    body = body.child(field(
        k,
        "Id",
        TextInput::new(id)
            .placeholder("Lowercase id")
            .label("Id")
            .on_edit(|s: &mut App| match &mut s.ui.bots.dialog {
                Some(Dialogs::Chat { id, .. }) => id,
                _ => &mut s.ui.bots.search,
            })
            .on_change(|s: &mut App, _: &mut Tx| {
                if let Some(Dialogs::Chat { auto, .. }) = &mut s.ui.bots.dialog {
                    *auto = false;
                }
            })
            .on_submit(|s: &mut App, _: &mut Tx| create_chat(s))
            .invalid(invalid)
            .build(k),
    ));
    if invalid {
        body = body.child(error_line(
            k,
            "Use lowercase letters, numbers and dashes only, starting with a letter (32 at most).",
        ));
    }
    let parents: &[&str] = match kind {
        ConversationKind::Section => &[],
        ConversationKind::Group => &["section"],
        _ => &["section", "group"],
    };
    if !parents.is_empty() {
        let mut options = vec![(String::new(), "No parent".to_owned())];
        options.extend(
            app.session
                .state
                .conversations
                .iter()
                .filter(|c| parents.contains(&c.normalized_kind()))
                .map(|c| (c.id.clone(), app.session.conversation_label(c))),
        );
        body = body.child(picker(
            app,
            k,
            "new-chat-parent",
            "Parent",
            options,
            &fleet.conv_parent,
            false,
            |s, value| s.session.fleet.conv_parent = value.to_owned(),
            over,
        ));
    }
    let disabled = !serabot_desktop::valid_slug(&slug);
    (body, footer(k, "Create", disabled, create_chat))
}

fn create_bot(app: &mut App) {
    if app.session.submit_new_bot() {
        close(app);
    }
}

fn model_options(app: &App, value_is_pair: bool) -> Vec<(String, String)> {
    let mut options = vec![(String::new(), "Use my default".to_owned())];
    if let Some(catalog) = &app.session.state.catalog {
        for provider in catalog
            .providers
            .iter()
            .filter(|p| p.data_egress_approved && !p.models.is_empty())
        {
            for model in &provider.models {
                let value = if value_is_pair {
                    format!("{}|{model}", provider.id)
                } else {
                    model.clone()
                };
                options.push((value, format!("{model} ({})", provider.id)));
            }
        }
    }
    options
}

fn picture_row(app: &App, k: &Kit, slot: ImageSlot) -> El {
    let (chosen, preview, glyph) = match &slot {
        ImageSlot::NewBot => (
            app.session.new_bot.avatar.is_some(),
            app.session
                .new_bot
                .avatar
                .as_ref()
                .map(|image| image.preview.clone()),
            app.session
                .new_bot
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "B".into()),
        ),
        ImageSlot::NewGroup => (
            app.session.new_group.avatar.is_some(),
            app.session
                .new_group
                .avatar
                .as_ref()
                .map(|image| image.preview.clone()),
            app.session
                .new_group
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "G".into()),
        ),
        _ => (false, None, "B".into()),
    };
    let pick = slot.clone();
    let mut line = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(avatars::preview(app, k, preview.as_deref(), &glyph, 48.0))
        .child(
            Button::new(if chosen {
                "Change picture"
            } else {
                "Choose picture"
            })
            .variant(ButtonVariant::Neutral)
            .on_press(move |_: &mut App, tx: &mut Tx| choose_picture(tx, pick.clone()))
            .build(k),
        );
    if chosen {
        line = line.child(
            Button::new("Remove picture")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut App| s.session.clear_image(slot.clone()))
                .build(k),
        );
    }
    line
}

fn new_bot(app: &App, k: &Kit, name: &TextEdit, over: &mut Vec<El>) -> (El, El) {
    let draft = &app.session.new_bot;
    let mut groups = vec![(String::new(), "No group".to_owned())];
    groups.extend(
        app.session
            .state
            .conversations
            .iter()
            .filter(|c| c.id.starts_with("room:"))
            .map(|c| (c.id.clone(), app.session.conversation_label(c))),
    );
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(field(
            k,
            "Name",
            TextInput::new(name)
                .label("Name")
                .placeholder("For example Travel planner")
                .on_edit(|s: &mut App| match &mut s.ui.bots.dialog {
                    Some(Dialogs::Bot { name }) => name,
                    _ => &mut s.ui.bots.search,
                })
                .on_change(|s: &mut App, _: &mut Tx| {
                    if let Some(Dialogs::Bot { name }) = &s.ui.bots.dialog {
                        s.session.new_bot.name = name.text.clone();
                        s.session.new_bot.error = None;
                    }
                })
                .on_submit(|s: &mut App, _: &mut Tx| create_bot(s))
                .build(k),
        ))
        .child(picture_row(app, k, ImageSlot::NewBot))
        .child(picker(
            app,
            k,
            "new-bot-model",
            "Model",
            model_options(app, false),
            &draft.model,
            false,
            |s, value| s.session.new_bot.model = value.to_owned(),
            over,
        ))
        .child(picker(
            app,
            k,
            "new-bot-group",
            "Add to a group",
            groups,
            &draft.group,
            false,
            |s, value| s.session.new_bot.group = value.to_owned(),
            over,
        ));
    if let Some(error) = &draft.error {
        body = body.child(error_line(k, error));
    }
    let ready = serabot_desktop::valid_display_name(draft.name.trim()) && app.session.ready();
    (body, footer(k, "Create bot", !ready, create_bot))
}

fn create_group(app: &mut App) {
    if app.session.submit_new_group() {
        close(app);
    }
}

fn group_edit(app: &mut App, which: u8) -> &mut TextEdit {
    match &mut app.ui.bots.dialog {
        Some(Dialogs::Group {
            name,
            description,
            rules,
            search,
        }) => match which {
            0 => name,
            1 => description,
            2 => rules,
            _ => search,
        },
        _ => &mut app.ui.bots.search,
    }
}

fn sync_group(app: &mut App) {
    if let Some(Dialogs::Group {
        name,
        description,
        rules,
        ..
    }) = &app.ui.bots.dialog
    {
        let draft = &mut app.session.new_group;
        draft.name = name.text.clone();
        draft.description = description.text.clone();
        draft.rules = rules.text.clone();
        draft.error = None;
    }
}

fn new_group(
    app: &App,
    k: &Kit,
    [name, description, rules, search]: [&TextEdit; 4],
    over: &mut Vec<El>,
) -> (El, El) {
    let session = &app.session;
    let draft = &session.new_group;
    let max = serabot_desktop::MAX_TEAM_MEMBERS;
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(field(
            k,
            "Name",
            TextInput::new(name)
                .label("Group name")
                .on_edit(|s: &mut App| group_edit(s, 0))
                .on_change(|s: &mut App, _: &mut Tx| sync_group(s))
                .build(k),
        ))
        .child(field(
            k,
            "Description",
            TextInput::new(description)
                .label("Description")
                .on_edit(|s: &mut App| group_edit(s, 1))
                .on_change(|s: &mut App, _: &mut Tx| sync_group(s))
                .build(k),
        ))
        .child(field(
            k,
            "Group rules",
            TextArea::new(rules)
                .auto_grow(2, 6)
                .label("Group rules")
                .placeholder("Rules every bot in this group reads before it answers.")
                .on_edit(|s: &mut App| group_edit(s, 2))
                .on_change(|s: &mut App, _: &mut Tx| sync_group(s))
                .build(k),
        ))
        .child(picture_row(app, k, ImageSlot::NewGroup))
        .child(picker(
            app,
            k,
            "new-group-model",
            "Model",
            model_options(app, true),
            &draft.model,
            false,
            |s, value| s.session.new_group.model = value.to_owned(),
            over,
        ));
    let mut members = col().w_full().gap(6.0).child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text(format!("Bots: {} of {max} chosen", draft.members.len()))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Clear all")
                    .variant(ButtonVariant::Ghost)
                    .disabled(draft.members.is_empty())
                    .on_press(|s: &mut App| s.session.new_group.members.clear())
                    .build(k),
            ),
    );
    let available: Vec<_> = session
        .state
        .listed_bots
        .iter()
        .filter(|bot| bot.enabled && bot.role != "orchestrator")
        .collect();
    if available.is_empty() {
        members = members.child(widgets::muted(
            k,
            "No bots yet. Create a bot first, then add it here.",
        ));
    } else {
        members = members.child(
            TextInput::new(search)
                .label("Search bots")
                .placeholder("Search bots")
                .on_edit(|s: &mut App| group_edit(s, 3))
                .build(k),
        );
        let needle = search.text.trim().to_lowercase();
        for bot in available {
            let label = session.bot_display_name(&bot.id);
            if !needle.is_empty() && !label.to_lowercase().contains(&needle) {
                continue;
            }
            let chosen = draft.members.contains(&bot.id);
            let id = bot.id.clone();
            let key = format!("member-{id}");
            members = members.child(
                el().key(key).child(
                    Checkbox::new(chosen)
                        .label(label)
                        .disabled(!chosen && draft.members.len() >= max)
                        .on_toggle(move |s: &mut App| {
                            let list = &mut s.session.new_group.members;
                            if let Some(at) = list.iter().position(|m| *m == id) {
                                list.remove(at);
                            } else if list.len() < serabot_desktop::MAX_TEAM_MEMBERS {
                                list.push(id.clone());
                            }
                        })
                        .build(k),
                ),
            );
        }
    }
    body = body.child(members);
    if let Some(error) = &draft.error {
        body = body.child(error_line(k, error));
    }
    let ready = serabot_desktop::valid_display_name(draft.name.trim()) && session.ready();
    (body, footer(k, "Create group", !ready, create_group))
}

fn team(app: &App, k: &Kit, search: &TextEdit) -> (El, El) {
    let session = &app.session;
    let state = &session.state;
    let mut body = col().w_full().gap(8.0).child(widgets::muted(
        k,
        "The bots SeraBot ships. Each one you add becomes your own bot.",
    ));
    if let Some(error) = &state.shipped_error {
        body = body.child(error_line(k, error));
    }
    if state.shipped_bots.len() > 3 {
        body = body.child(
            TextInput::new(search)
                .label("Search the team")
                .placeholder("Search the team")
                .on_edit(|s: &mut App| match &mut s.ui.bots.dialog {
                    Some(Dialogs::Team { search }) => search,
                    _ => &mut s.ui.bots.search,
                })
                .build(k),
        );
    }
    if !state.shipped_loaded {
        body = body.child(widgets::muted(k, "Loading the team\u{2026}"));
    } else if state.shipped_bots.is_empty() {
        body = body.child(widgets::muted(k, "This server ships no extra bots."));
    }
    let needle = search.text.trim().to_lowercase();
    let busy = session.bot_settings.lifecycle_busy;
    for bot in meet_order(&state.shipped_bots) {
        let name = shipped_label(bot);
        if !needle.is_empty() && !name.to_lowercase().contains(&needle) {
            continue;
        }
        let status = if !bot.installed {
            ""
        } else if bot.role == "orchestrator" {
            "Required"
        } else if bot.enabled {
            "Enabled"
        } else {
            "Disabled"
        };
        let mut copy = col().grow(1.0).min_w(0.0).child(
            text(name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        );
        if let Some(description) = &bot.description {
            copy = copy.child(
                text(description.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap(),
            );
        }
        if !status.is_empty() {
            copy = copy.child(text(status).font(k.ty.small).color(k.c.text_muted));
        }
        let mut actions = row().gap(6.0).items_center();
        let id = bot.id.clone();
        if !bot.installed {
            let adding = state.shipped_installing.as_deref() == Some(id.as_str());
            actions = actions.child(
                Button::new(if adding {
                    "Adding\u{2026}"
                } else {
                    "Add to my team"
                })
                .variant(ButtonVariant::Neutral)
                .disabled(state.shipped_installing.is_some())
                .on_press(move |s: &mut App| s.session.install_shipped_bot(id.clone()))
                .build(k)
                .key(format!("install-{}", bot.id)),
            );
        } else {
            let chat = id.clone();
            actions = actions.child(
                Button::new("Chat")
                    .variant(ButtonVariant::Ghost)
                    .disabled(!bot.enabled)
                    .on_press(move |s: &mut App| {
                        close(s);
                        s.session.open_bot_chat(chat.clone());
                    })
                    .build(k)
                    .key(format!("chat-{}", bot.id)),
            );
            if serabot_desktop::can_remove_bot(&bot.id, &bot.role) {
                let toggle = id.clone();
                let on = bot.enabled;
                actions = actions.child(
                    Button::new(if on { "Disable" } else { "Enable" })
                        .variant(ButtonVariant::Ghost)
                        .disabled(busy)
                        .on_press(move |s: &mut App| {
                            s.session.set_bot_enabled(toggle.clone(), !on);
                        })
                        .build(k)
                        .key(format!("toggle-{}", bot.id)),
                );
                // A second press confirms; the row's menu state holds which.
                let armed = app.ui.bots.menu.as_deref() == Some(format!("remove-{id}").as_str());
                actions = actions.child(
                    Button::new(if armed { "Confirm remove" } else { "Remove" })
                        .variant(if armed {
                            ButtonVariant::Danger
                        } else {
                            ButtonVariant::Ghost
                        })
                        .disabled(busy)
                        .on_press(move |s: &mut App| {
                            let arm = format!("remove-{id}");
                            if s.ui.bots.menu.as_deref() == Some(arm.as_str()) {
                                s.ui.bots.menu = None;
                                s.session.remove_shipped_bot(id.clone());
                            } else {
                                s.ui.bots.menu = Some(arm);
                            }
                        })
                        .build(k)
                        .key(format!("remove-{}", bot.id)),
                );
            }
        }
        body = body.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .py(6.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
                .child(copy)
                .child(actions),
        );
    }
    let foot = row().w_full().justify_end().child(
        Button::new("Done")
            .variant(ButtonVariant::Submit)
            .on_press(close)
            .build(k),
    );
    (body, foot)
}

fn send_reply(app: &mut App) {
    app.session.send_onboarding_reply();
    if app.session.onboarding_ui.input.trim().is_empty() {
        app.ui.bots.form.onboard = TextEdit::new("");
    }
}

fn onboarding(app: &App, k: &Kit, layer: &mut Vec<El>) {
    let session = &app.session;
    let ui = &session.onboarding_ui;
    if !ui.open {
        return;
    }
    let talk = session
        .state
        .onboarding
        .as_ref()
        .filter(|talk| talk.bot == ui.bot);
    let name = talk
        .map(|talk| talk.name.clone())
        .unwrap_or_else(|| session.bot_display_name(&ui.bot));
    let done = talk.is_some_and(|talk| talk.done);
    let mut body = col().w_full().gap(10.0);
    for line in talk.iter().flat_map(|talk| talk.messages.iter()) {
        let mine = line.from != "bot" && line.from != "assistant";
        body = body.child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(if mine { "You".to_owned() } else { name.clone() })
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    text(line.text.clone())
                        .font(k.ty.body)
                        .color(k.c.text_base)
                        .wrap(),
                ),
        );
    }
    if ui.waiting {
        body = body.child(widgets::muted(k, &format!("{name} is thinking\u{2026}")));
    }
    if let Some(error) = &ui.error {
        body = body.child(error_line(k, error));
    }
    let can_confirm = talk.is_some_and(|talk| talk.can_confirm) && !done;
    if can_confirm {
        body = body.child(widgets::muted(k, "Or type what to change below."));
    }
    if !done {
        body = body.child(
            TextInput::new(&app.ui.bots.form.onboard)
                .label("Your answer")
                .placeholder("Type your answer and press Enter")
                .on_edit(|s: &mut App| &mut s.ui.bots.form.onboard)
                .on_change(|s: &mut App, _: &mut Tx| {
                    s.session.onboarding_ui.input = s.ui.bots.form.onboard.text.clone();
                })
                .on_submit(|s: &mut App, _: &mut Tx| send_reply(s))
                .build(k)
                .autofocus(),
        );
    }
    let mut foot = row().w_full().gap(8.0).justify_end().child(
        Button::new(if done { "Close" } else { "Skip for now" })
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut App| s.session.close_onboarding())
            .build(k),
    );
    if done {
        let bot = ui.bot.clone();
        foot = foot.child(
            Button::new("Start chatting")
                .variant(ButtonVariant::Submit)
                .on_press(move |s: &mut App| {
                    s.session.close_onboarding();
                    s.session.open_bot_chat(bot.clone());
                })
                .build(k),
        );
    } else if can_confirm {
        foot = foot.child(
            Button::new("Looks right, save it")
                .variant(ButtonVariant::Submit)
                .disabled(ui.waiting)
                .on_press(|s: &mut App| s.session.confirm_onboarding())
                .build(k),
        );
    }
    Dialog::new("onboarding", format!("Waking up {name}"))
        .child(body)
        .footer(foot)
        .width(560.0)
        .body_scrollable(true)
        .open(true)
        .on_close(|s: &mut App| s.session.close_onboarding())
        .build(k, layer);
}

pub(super) fn draw(app: &App, k: &Kit, layer: &mut Vec<El>) {
    onboarding(app, k, layer);
    let Some(dialog) = &app.ui.bots.dialog else {
        return;
    };
    let mut over = Vec::new();
    let (title, (body, foot)) = match dialog {
        Dialogs::Chat { name, id, .. } => {
            ("New conversation", new_chat(app, k, name, id, &mut over))
        }
        Dialogs::Bot { name } => ("New bot", new_bot(app, k, name, &mut over)),
        Dialogs::Group {
            name,
            description,
            rules,
            search,
        } => (
            "New group",
            new_group(app, k, [name, description, rules, search], &mut over),
        ),
        Dialogs::Team { search } => ("Meet your team", team(app, k, search)),
    };
    Dialog::new("bots-dialog", title)
        .child(body)
        .footer(foot)
        .width(520.0)
        .body_scrollable(true)
        .open(true)
        .on_close(close)
        .build(k, layer);
    layer.extend(over);
}

#[cfg(test)]
mod tests {
    use super::slugify_title;

    #[test]
    fn names_become_ids() {
        assert_eq!(slugify_title("Finance & Legal"), "finance-legal");
        assert_eq!(slugify_title("  123 Launch Plan! "), "launch-plan");
        assert_eq!(slugify_title("Q4-Ops_2026"), "q4-ops-2026");
        assert_eq!(slugify_title("12345"), "");
    }
}
