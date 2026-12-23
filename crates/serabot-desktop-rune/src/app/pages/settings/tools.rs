//! Tools: the learning queue, the Python workspace, the local Rust helper,
//! the prompt library and tool packs. Custom tools are in `custom_tools`.

use rune::{El, TextEdit, col, row, text};
use rune_kit::{ButtonVariant, Kit};

use serabot_desktop::capabilities::KNOWN_TOOL_PACKS;

use super::ui::{self, Tone};
use super::{Confirm, custom_tools, watch};
use crate::app::App;

#[derive(Default)]
pub struct Forms {
    /// The proposal being edited before approval.
    editing: Option<String>,
    description: TextEdit,
    body: TextEdit,
    /// The proposal whose skill text is open.
    preview: Option<String>,
    packages: TextEdit,
    lsp_path: TextEdit,
    slash: TextEdit,
    title: TextEdit,
    bot: TextEdit,
    prompt: TextEdit,
    pub(super) custom: custom_tools::Forms,
}

pub fn load(app: &mut App) {
    load_proposals(app);
    load_python(app);
    custom_tools::load(app);
    load_prompts(app);
}

// Learning queue.

fn load_proposals(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "proposals",
        "Could not load proposed skills.",
        |api, _| {
            api.list_skill_proposals("pending")
                .map_err(|e| e.to_string())
        },
        |data, list| data.proposals = Some(list),
    );
}

fn edit_proposal(app: &mut App, id: &str) {
    let Some(found) = app
        .ui
        .settings
        .remote
        .lock()
        .proposals
        .as_ref()
        .and_then(|list| list.iter().find(|p| p.id == id).cloned())
    else {
        return;
    };
    let forms = &mut app.ui.settings.tools;
    forms.editing = Some(found.id);
    forms.description = TextEdit::new(found.description);
    forms.body = TextEdit::new(found.body);
}

/// `edited` publishes what is in the editor instead of the staged draft.
fn approve(app: &mut App, id: String, slug: String, edited: bool) {
    let forms = &app.ui.settings.tools;
    let change = edited.then(|| (forms.description.text.clone(), forms.body.text.clone()));
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "proposals",
        "Could not publish the skill.",
        move |api, _| {
            let (description, body) = match &change {
                Some((description, body)) => (Some(description.as_str()), Some(body.as_str())),
                None => (None, None),
            };
            api.approve_skill_proposal(&id, description, body)
                .map_err(|e| e.to_string())?;
            api.list_skill_proposals("pending")
                .map_err(|e| e.to_string())
        },
        move |data, list| {
            data.proposals = Some(list);
            data.wrote("proposals", format!("Published user skill '{slug}'."));
        },
    );
}

fn dismiss(app: &mut App, id: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "proposals",
        "Could not dismiss the proposal.",
        move |api, _| {
            api.reject_skill_proposal(&id).map_err(|e| e.to_string())?;
            api.list_skill_proposals("pending")
                .map_err(|e| e.to_string())
        },
        |data, list| {
            data.proposals = Some(list);
            data.wrote("proposals", "Proposal dismissed.");
        },
    );
}

fn proposals_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.tools;
    let busy = data.is_busy("proposals");
    let mut body = Vec::new();
    match data.notes.get("proposals") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    let saved = data.saved_count("proposals");
    if saved > 0 {
        body.push(ui::once(format!("proposals-saved-{saved}"), |s, _| {
            s.ui.settings.tools.editing = None
        }));
    }
    match &data.proposals {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(list) if list.is_empty() => body.push(ui::small(
            k,
            "No proposed skills. When a bot drafts one, you review it here.",
        )),
        Some(list) => {
            for item in list {
                let editing = forms.editing.as_deref() == Some(item.id.as_str());
                let open = forms.preview.as_deref() == Some(item.id.as_str());
                let title = if item.name.is_empty() {
                    item.slug.clone()
                } else {
                    item.name.clone()
                };
                let mut block = col()
                    .key(format!("proposal-{}", item.id))
                    .w_full()
                    .gap(8.0)
                    .child(ui::divider(k))
                    .child(ui::strong(k, title))
                    .child(ui::small(
                        k,
                        format!(
                            "{}{}",
                            item.slug,
                            item.source_bot
                                .as_deref()
                                .map(|b| format!(" \u{b7} from {b}"))
                                .unwrap_or_default()
                        ),
                    ))
                    .child(ui::body(k, item.description.clone()));
                if !item.rationale.is_empty() {
                    block = block.child(ui::small(k, item.rationale.clone()));
                }
                let (approve_id, approve_slug) = (item.id.clone(), item.slug.clone());
                if editing {
                    block = block
                        .child(ui::field(
                            k,
                            "Skill description",
                            &forms.description,
                            "",
                            |s| &mut s.ui.settings.tools.description,
                        ))
                        .child(ui::area(k, "SKILL.md body", &forms.body, 10, |s| {
                            &mut s.ui.settings.tools.body
                        }))
                        .child(ui::actions(vec![
                            ui::row_button(
                                k,
                                format!("publish-edit-{}", item.id),
                                "Save & Publish",
                                ButtonVariant::Submit,
                                !busy,
                                move |s| {
                                    approve(s, approve_id.clone(), approve_slug.clone(), true)
                                },
                            ),
                            ui::ghost(k, "Cancel Edit", |s| s.ui.settings.tools.editing = None),
                        ]));
                } else {
                    if open {
                        block = block.child(
                            text(item.body.clone())
                                .font(k.ty.small.mono())
                                .color(k.c.text_muted)
                                .wrap()
                                .w_full(),
                        );
                    }
                    let (edit, drop_id, show) =
                        (item.id.clone(), item.id.clone(), item.id.clone());
                    block = block.child(ui::actions(vec![
                        ui::row_button(
                            k,
                            format!("publish-{}", item.id),
                            "Approve & Publish",
                            ButtonVariant::Submit,
                            !busy,
                            move |s| approve(s, approve_id.clone(), approve_slug.clone(), false),
                        ),
                        ui::row_button(
                            k,
                            format!("edit-{}", item.id),
                            "Edit",
                            ButtonVariant::Neutral,
                            true,
                            move |s| edit_proposal(s, &edit),
                        ),
                        ui::row_button(
                            k,
                            format!("preview-{}", item.id),
                            if open { "Hide draft" } else { "Read draft" },
                            ButtonVariant::Ghost,
                            true,
                            move |s| {
                                let open = &mut s.ui.settings.tools.preview;
                                *open = if open.as_deref() == Some(show.as_str()) {
                                    None
                                } else {
                                    Some(show.clone())
                                };
                            },
                        ),
                        ui::row_button(
                            k,
                            format!("dismiss-{}", item.id),
                            "Dismiss",
                            ButtonVariant::Ghost,
                            !busy,
                            move |s| dismiss(s, drop_id.clone()),
                        ),
                    ]));
                }
                body.push(block);
            }
        }
    }
    ui::card(
        k,
        "Proposed skills (learning queue)",
        "Draft skills staged by bots. Drafts never run until you review and publish them.",
        vec![ui::ghost(k, "Refresh", load_proposals).key("proposals-refresh")],
        body,
    )
}

// Python workspace.

fn load_python(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "python",
        "Could not load the Python workspace.",
        |api, _| api.python_status().map_err(|e| e.to_string()),
        |data, status| data.python = Some(status),
    );
}

fn install(app: &mut App, packages: Vec<String>) {
    let creds = app.session.credentials.clone();
    watch(app);
    app.ui.settings.remote.run(
        creds,
        "python",
        "The installation did not finish.",
        move |api, _| api.python_install(&packages).map_err(|e| e.to_string()),
        |data, reply| {
            data.python = Some(reply.status);
            let notice = if reply.installed.is_empty() {
                "Workspace is ready.".to_owned()
            } else {
                format!("Installed {}.", reply.installed.join(", "))
            };
            data.wrote("python", notice);
        },
    );
}

/// Names typed with commas or spaces between them.
pub fn package_names(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

fn python_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.tools;
    let busy = data.is_busy("python");
    let mut body = Vec::new();
    match data.notes.get("python") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    let saved = data.saved_count("python");
    if saved > 0 {
        body.push(ui::once(format!("python-saved-{saved}"), |s, _| {
            s.ui.settings.tools.packages = TextEdit::default()
        }));
    }
    let mut aside = vec![ui::ghost(k, "Refresh", load_python).key("python-refresh")];
    match &data.python {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(status) => {
            aside.insert(
                0,
                if !status.enabled {
                    ui::chip(k, Tone::Muted, "Off")
                } else if status.installing {
                    ui::chip(k, Tone::Warn, "Installing")
                } else if status.ready {
                    ui::chip(k, Tone::Ok, "Ready")
                } else {
                    ui::chip(k, Tone::Warn, "Not prepared")
                },
            );
            if let Some(error) = &status.error {
                body.push(ui::error(k, error));
            }
            if let Some(version) = &status.python_version {
                body.push(ui::kv(k, "Python version", version.clone()));
            }
            body.push(ui::kv(
                k,
                "Network",
                if status.block_network {
                    "Blocked while code runs"
                } else {
                    "Allowed"
                },
            ));
            if !status.default_packages.is_empty() {
                body.push(ui::kv(
                    k,
                    "Included packages",
                    status.default_packages.join(", "),
                ));
            }
            if !status.extra_packages.is_empty() {
                body.push(ui::kv(
                    k,
                    "Added packages",
                    status.extra_packages.join(", "),
                ));
            }
            body.push(ui::actions(vec![ui::button(
                k,
                "Prepare / Repair Workspace",
                ButtonVariant::Neutral,
                status.enabled && !busy && !status.installing,
                |s| install(s, Vec::new()),
            )]));
            if status.allow_dynamic_packages {
                body.push(ui::field(
                    k,
                    "Extra packages",
                    &forms.packages,
                    "openpyxl, pandas",
                    |s| &mut s.ui.settings.tools.packages,
                ));
                body.push(ui::actions(vec![ui::button(
                    k,
                    "Install packages",
                    ButtonVariant::Neutral,
                    status.enabled && !busy && !forms.packages.text.trim().is_empty(),
                    |s| {
                        let names = package_names(&s.ui.settings.tools.packages.text);
                        install(s, names);
                    },
                )]));
            }
        }
    }
    ui::card(
        k,
        "Python workspace",
        "Where bots run Python for documents and calculations.",
        aside,
        body,
    )
}

// Local Rust helper.

fn lsp_card(app: &App, k: &Kit) -> El {
    let prefs = &app.session.prefs;
    let forms = &app.ui.settings.tools;
    let saved = prefs.rust_analyzer_path.clone().unwrap_or_default();
    let fill = saved.clone();
    let body = vec![
        ui::once("lsp-fill".into(), move |s, _| {
            s.ui.settings.tools.lsp_path = TextEdit::new(fill.clone())
        }),
        ui::toggle(
            k,
            "lsp-enabled",
            "Use rust-analyzer on this computer",
            "Shows errors and hints for Rust files on the Projects page. Off by default.",
            prefs.lsp_enabled,
            |s| {
                let mut prefs = s.session.prefs.clone();
                prefs.lsp_enabled = !prefs.lsp_enabled;
                s.session.set_prefs(prefs);
            },
        ),
        ui::field(
            k,
            "Path to rust-analyzer",
            &forms.lsp_path,
            "Leave empty to find it automatically",
            |s| &mut s.ui.settings.tools.lsp_path,
        ),
        ui::actions(vec![ui::button(
            k,
            "Save Path",
            ButtonVariant::Neutral,
            forms.lsp_path.text.trim() != saved,
            |s| {
                let path = s.ui.settings.tools.lsp_path.text.trim().to_owned();
                let mut prefs = s.session.prefs.clone();
                prefs.rust_analyzer_path = (!path.is_empty()).then_some(path);
                s.session.set_prefs(prefs);
            },
        )]),
    ];
    ui::card(k, "Rust language help", "", vec![], body)
}

// Prompt library.

fn load_prompts(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "prompts",
        "Could not load your prompts.",
        |api, _| api.list_prompts().map_err(|e| e.to_string()),
        |data, list| data.prompts = Some(list),
    );
}

fn save_prompt(app: &mut App) {
    let forms = &app.ui.settings.tools;
    let slash = forms.slash.text.trim().trim_start_matches('/').to_owned();
    let title = forms.title.text.trim().to_owned();
    let body = forms.prompt.text.trim().to_owned();
    let bot = forms.bot.text.trim().to_owned();
    if slash.is_empty() || title.is_empty() || body.is_empty() {
        app.ui
            .settings
            .remote
            .lock()
            .fail("prompts", "A prompt needs a command, a title and a body.");
        return;
    }
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "prompts",
        "Could not save the prompt.",
        move |api, _| {
            api.upsert_prompt(&slash, &title, &body, (!bot.is_empty()).then_some(&bot))
                .map_err(|e| e.to_string())?;
            api.list_prompts().map_err(|e| e.to_string())
        },
        |data, list| {
            data.prompts = Some(list);
            data.wrote("prompts", "Prompt template saved.");
        },
    );
}

pub fn delete_prompt(app: &mut App, slash: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "prompts",
        "Could not delete the prompt.",
        move |api, _| {
            api.delete_prompt(&slash).map_err(|e| e.to_string())?;
            api.list_prompts().map_err(|e| e.to_string())
        },
        |data, list| {
            data.prompts = Some(list);
            data.ok("prompts", "Prompt deleted.");
        },
    );
}

fn clear_prompt(app: &mut App) {
    let forms = &mut app.ui.settings.tools;
    forms.slash = TextEdit::default();
    forms.title = TextEdit::default();
    forms.bot = TextEdit::default();
    forms.prompt = TextEdit::default();
}

fn prompts_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let forms = &app.ui.settings.tools;
    let busy = data.is_busy("prompts");
    let mut body = Vec::new();
    match data.notes.get("prompts") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    let saved = data.saved_count("prompts");
    if saved > 0 {
        body.push(ui::once(format!("prompts-saved-{saved}"), |s, _| {
            clear_prompt(s)
        }));
    }
    match &data.prompts {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::small(k, "Nothing loaded yet. Press Refresh.")),
        Some(list) if list.is_empty() => body.push(ui::small(
            k,
            "No prompts yet. Save one below and type its command in any chat.",
        )),
        Some(list) => {
            for item in list {
                let edit = item.clone();
                let delete = item.slash.clone();
                body.push(
                    col().w_full().gap(8.0).child(ui::divider(k)).child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(8.0)
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(2.0)
                                    .child(ui::strong(k, format!("/{}", item.slash)))
                                    .child(ui::small(k, item.title.clone())),
                            )
                            .child(ui::row_button(
                                k,
                                format!("prompt-edit-{}", item.slash),
                                "Edit",
                                ButtonVariant::Neutral,
                                true,
                                move |s| {
                                    let forms = &mut s.ui.settings.tools;
                                    forms.slash = TextEdit::new(edit.slash.clone());
                                    forms.title = TextEdit::new(edit.title.clone());
                                    forms.bot =
                                        TextEdit::new(edit.bot_name.clone().unwrap_or_default());
                                    forms.prompt = TextEdit::new(edit.body.clone());
                                },
                            ))
                            .child(ui::row_button(
                                k,
                                format!("prompt-delete-{}", item.slash),
                                "Delete",
                                ButtonVariant::Ghost,
                                true,
                                move |s| {
                                    s.ui.settings.confirm =
                                        Some(Confirm::DeletePrompt(delete.clone()))
                                },
                            )),
                    ),
                );
            }
        }
    }
    body.push(ui::divider(k));
    body.push(ui::field(
        k,
        "Command",
        &forms.slash,
        "weekly-report",
        |s| &mut s.ui.settings.tools.slash,
    ));
    body.push(ui::field(
        k,
        "Title",
        &forms.title,
        "Weekly report",
        |s| &mut s.ui.settings.tools.title,
    ));
    body.push(ui::field(
        k,
        "Preferred bot (optional)",
        &forms.bot,
        "Bot name",
        |s| &mut s.ui.settings.tools.bot,
    ));
    body.push(ui::area(k, "Prompt", &forms.prompt, 4, |s| {
        &mut s.ui.settings.tools.prompt
    }));
    body.push(ui::actions(vec![
        ui::button(
            k,
            "Save prompt",
            ButtonVariant::Neutral,
            !busy,
            save_prompt,
        ),
        ui::ghost(k, "Clear", clear_prompt),
    ]));
    ui::card(
        k,
        "Prompt library",
        "Reusable messages you can insert with a slash command.",
        vec![ui::ghost(k, "Refresh", load_prompts).key("prompts-refresh")],
        body,
    )
}

fn packs_card(k: &Kit) -> El {
    let chips = KNOWN_TOOL_PACKS
        .iter()
        .map(|pack| ui::chip(k, Tone::Muted, (*pack).to_owned()))
        .collect::<Vec<_>>();
    ui::card(
        k,
        "Tool packs",
        "Groups of tools a bot loads when it needs them. Choose packs for one bot in that bot's settings.",
        vec![],
        vec![row().w_full().flex_wrap().gap(8.0).children(chips)],
    )
}

pub fn view(app: &App, k: &Kit) -> Vec<El> {
    vec![
        proposals_card(app, k),
        python_card(app, k),
        custom_tools::card(app, k),
        lsp_card(app, k),
        prompts_card(app, k),
        packs_card(k),
    ]
}
