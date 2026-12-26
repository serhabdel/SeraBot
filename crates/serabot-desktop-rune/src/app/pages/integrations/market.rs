//! The plugin catalogue, one plugin's page, and custom MCP servers.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{ButtonVariant, Checkbox, Kit, SegmentedControl};
use serabot_desktop::integrations::{plugin_entry, plugin_tone};
use serabot_desktop::marketplace::{
    self, COMING_SOON, IntegrityPin, PluginAction, PluginDetail, RUNTIME_CALLS_PLUGINS,
    StatusFilter,
};
use serabot_desktop::{CustomMcpServerRecord, CustomMcpServerSaveBody};

use super::parts::{self, chip, note, styled};
use super::{Confirm, accounts, inbox, remote};
use crate::app::{App, icons, widgets};

const STATUSES: [StatusFilter; 3] = [
    StatusFilter::All,
    StatusFilter::Installed,
    StatusFilter::Available,
];

pub fn tab(s: &App, k: &Kit) -> Vec<El> {
    let state = &s.session.state;
    let st = &s.ui.integrations;
    let mut out = Vec::new();
    if state.marketplace_unavailable {
        out.push(widgets::empty(
            k,
            &icons::CONNECTORS,
            "Marketplace not available",
            "This server does not offer plugins yet.",
            None,
        ));
        return out;
    }
    if !state.connected {
        out.push(widgets::empty(
            k,
            &icons::CONNECTORS,
            "Not connected",
            "Plugins show up once SeraBot reaches your server.",
            None,
        ));
        return out;
    }
    if let Some(error) = &state.marketplace_error
        && s.session.marketplace_open.is_none()
    {
        out.push(widgets::failed(k, error, |a| {
            a.session.refresh_marketplace()
        }));
    }
    if !state.marketplace_loaded {
        out.push(note(k, "Loading plugins…"));
        out.extend(custom(s, k));
        out.extend(integrity_section(s, k));
        return out;
    }
    if !RUNTIME_CALLS_PLUGINS {
        out.push(parts::warning(k, COMING_SOON));
    }
    let query = st.search.text.clone();
    let shown = marketplace::filter_plugins_with_status(
        &state.marketplace,
        &query,
        &st.category,
        st.status,
    );
    if state.marketplace.is_empty() {
        out.push(widgets::empty(
            k,
            &icons::CONNECTORS,
            "No plugins in this catalog yet",
            "Plugins your server offers show up here.",
            None,
        ));
        out.extend(custom(s, k));
        out.extend(integrity_section(s, k));
        return out;
    }
    let counts = marketplace::category_counts(&state.marketplace);
    let mut chips = vec![category_button(
        k,
        "",
        "All",
        &st.category,
        state.marketplace.len(),
    )];
    for (name, count) in &counts {
        chips.push(category_button(k, name, name, &st.category, *count));
    }
    out.push(parts::actions(chips));
    let labels: Vec<&str> = STATUSES.iter().map(|f| f.label()).collect();
    let selected = STATUSES.iter().position(|f| *f == st.status);
    out.push(
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                SegmentedControl::new(&labels, selected)
                    .key("status-filter")
                    .label("Status")
                    .fit()
                    .on_pick(|a: &mut App, i, _| a.ui.integrations.status = STATUSES[i])
                    .build(k),
            )
            .child(note(k, &format!("{} shown", shown.len()))),
    );
    if shown.is_empty() {
        out.push(widgets::empty(
            k,
            &icons::SEARCH,
            "No plugins match",
            "Try another search or category.",
            Some(parts::button(
                k,
                "clear-filters",
                "Clear filters",
                |a, _| {
                    let st = &mut a.ui.integrations;
                    st.search = TextEdit::new("");
                    st.category.clear();
                    st.status = StatusFilter::All;
                },
            )),
        ));
    } else {
        let mut list = col().w_full().gap(2.0);
        for plugin in shown {
            let entry = plugin_entry(plugin);
            let slug = plugin.slug.clone();
            list = list.child(parts::open_row(
                k,
                &format!("plugin-{}", plugin.slug),
                &entry.name,
                &entry.blurb,
                Some((plugin_tone(plugin.state()), plugin.state().label())),
                move |a| a.session.open_plugin(slug.clone()),
            ));
        }
        out.push(list);
    }
    out.extend(custom(s, k));
    out.extend(integrity_section(s, k));
    out
}

fn category_button(k: &Kit, value: &str, label: &str, current: &str, count: usize) -> El {
    let value = value.to_owned();
    styled(
        k,
        &format!("category-{label}"),
        &format!("{label} {count}"),
        if current == value {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Ghost
        },
        false,
        move |a, _| a.ui.integrations.category = value.clone(),
    )
}

/// The dialog for the open plugin.
pub fn plugin(s: &App, k: &Kit, slug: &str, layer: &mut Vec<El>) {
    let state = &s.session.state;
    let detail = state
        .marketplace_detail
        .as_ref()
        .filter(|d| d.plugin.slug == slug);
    let close: fn(&mut App) = |a| {
        a.ui.integrations.config.clear();
        a.ui.integrations.config_error = None;
        a.session.close_plugin();
    };
    let Some(detail) = detail else {
        let mut content = Vec::new();
        match &state.marketplace_error {
            Some(error) => {
                content.push(parts::error(k, error));
                let slug = slug.to_owned();
                content.push(parts::actions(vec![parts::button(
                    k,
                    "plugin-retry",
                    "Retry",
                    move |a, _| a.session.open_plugin(slug.clone()),
                )]));
            }
            None => content.push(note(k, "Loading this plugin…")),
        }
        parts::dialog(k, layer, "plugin-sheet", "Plugin", content, None, close);
        return;
    };
    let content = plugin_body(s, k, detail);
    parts::dialog(
        k,
        layer,
        "plugin-sheet",
        &detail.plugin.name,
        content,
        None,
        close,
    );
}

fn plugin_body(s: &App, k: &Kit, detail: &PluginDetail) -> Vec<El> {
    let info = &detail.plugin;
    let status = detail.state();
    let mut out = vec![
        parts::body(k, &info.tagline),
        row()
            .gap(8.0)
            .items_center()
            .child(chip(k, plugin_tone(status), status.label()))
            .child(note(k, &format!("{} {}", info.category, info.version))),
    ];
    if let Some(error) = &s.session.state.marketplace_error {
        out.push(parts::error(k, error));
    }
    let block = detail.activation_block();
    if let Some(block) = block {
        out.push(parts::warning(k, block.message()));
    }
    out.push(note(k, &info.description));
    if !info.prompts.is_empty() {
        out.push(widgets::section_title(k, "Try asking"));
        out.extend(info.prompts.iter().map(|p| note(k, &p.text)));
    }
    if !info.permissions.egress.is_empty() {
        out.push(widgets::section_title(k, "Sites it can reach"));
        out.push(note(k, &info.permissions.egress.join(", ")));
    }
    let links: Vec<El> = [
        ("Website", &info.website_url),
        ("Privacy", &info.privacy_policy_url),
        ("Terms", &info.terms_url),
    ]
    .into_iter()
    .filter_map(|(label, url)| {
        let url = url.clone().filter(|u| marketplace::safe_link(u))?;
        Some(parts::ghost(k, label, label, move |a, _| {
            a.session.open_in_browser(url.clone());
        }))
    })
    .collect();
    if !links.is_empty() {
        out.push(parts::actions(links));
    }
    if block.is_none() && detail.installed() && !detail.fields().is_empty() {
        out.extend(config(s, k, detail));
    }
    if detail.installed() && detail.uses_oauth() && block.is_none() {
        out.push(accounts::accounts(s, k, detail));
    }
    if detail.installed() && detail.fully_configured() && detail.signed_in() && block.is_none() {
        out.push(accounts::tools(s, k, &info.slug));
    }
    let busy = s.session.marketplace_busy;
    let mut buttons = Vec::new();
    for action in marketplace::actions_for(detail) {
        let slug = info.slug.clone();
        let (variant, ask) = match action {
            PluginAction::Install | PluginAction::Enable => (ButtonVariant::Submit, false),
            PluginAction::Disable => (ButtonVariant::Neutral, false),
            PluginAction::Uninstall => (ButtonVariant::Danger, true),
        };
        buttons.push(styled(
            k,
            &format!("plugin-{}", action.label()),
            action.label(),
            variant,
            busy,
            move |a, _| {
                if ask {
                    a.ui.integrations.confirm = Some(Confirm::Uninstall(slug.clone()));
                } else {
                    a.session.plugin_action(slug.clone(), action);
                }
            },
        ));
    }
    if busy {
        out.push(note(k, "Working…"));
    }
    if !buttons.is_empty() {
        out.push(parts::actions(buttons));
    }
    out
}

fn config(s: &App, k: &Kit, detail: &PluginDetail) -> Vec<El> {
    let st = &s.ui.integrations;
    let slug = detail.plugin.slug.clone();
    let mut out = vec![widgets::section_title(k, "Settings")];
    for field in detail.fields() {
        let id = field.id.clone();
        let label = if field.label.is_empty() {
            field.id.clone()
        } else {
            field.label.clone()
        };
        let lens = id.clone();
        let edit = st.config.get(&id).unwrap_or(&st.blank);
        let shown = st.revealed.contains(id.as_str());
        let toggle = id.clone();
        let send = slug.clone();
        let input = rune_kit::TextInput::new(edit)
            .label(label.clone())
            .width(None)
            .secure()
            .revealed(shown)
            .on_edit(move |a: &mut App| a.ui.integrations.config.entry(lens.clone()).or_default())
            .on_submit(move |a: &mut App, _: &mut Tx| save_config(a, &send))
            .build(k);
        let line = row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                col()
                    .key(format!("field-{id}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .child(input),
            )
            .child(parts::ghost(
                k,
                &format!("reveal-{id}"),
                if shown { "Hide" } else { "Show" },
                move |a, _| a.ui.integrations.toggle(&toggle),
            ));
        out.push(parts::labelled(k, &label, line));
        out.push(
            row()
                .gap(8.0)
                .items_center()
                .child(chip(
                    k,
                    if field.configured {
                        serabot_desktop::theme::Tone::Ok
                    } else {
                        serabot_desktop::theme::Tone::Muted
                    },
                    if field.configured {
                        "Configured"
                    } else {
                        "Not set"
                    },
                ))
                .child(note(k, &field.hint)),
        );
        if let Some(url) = field.docs_url.clone().filter(|u| marketplace::safe_link(u)) {
            out.push(parts::actions(vec![parts::ghost(
                k,
                &format!("docs-{id}"),
                "Where do I find this?",
                move |a, _| a.session.open_in_browser(url.clone()),
            )]));
        }
    }
    if let Some(error) = &st.config_error {
        out.push(parts::error(k, error));
    }
    out.push(note(
        k,
        "Values are sent to the server and kept in your private storage. They are never shown again here.",
    ));
    let busy = s.session.marketplace_busy;
    out.push(parts::actions(vec![styled(
        k,
        "save-config",
        "Save",
        ButtonVariant::Neutral,
        busy,
        move |a, _| save_config(a, &slug),
    )]));
    out
}

fn save_config(app: &mut App, slug: &str) {
    let Some(detail) = app.session.state.marketplace_detail.as_ref() else {
        return;
    };
    let fields = detail.fields();
    let typed = &app.ui.integrations.config;
    let values = marketplace::config_values(&fields, |id| {
        typed.get(id).map_or("", |edit| edit.text.as_str())
    });
    match values {
        Ok(values) => {
            for edit in app.ui.integrations.config.values_mut() {
                parts::wipe(edit);
            }
            app.ui.integrations.config_error = None;
            app.session.save_plugin_config(slug.to_owned(), values);
        }
        Err(message) => app.ui.integrations.config_error = Some(message),
    }
}

// ---- Custom MCP servers ----------------------------------------------------

#[derive(Default)]
pub struct McpServers {
    pub list: Option<Result<Vec<CustomMcpServerRecord>, String>>,
    pub form: Option<McpForm>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub busy: bool,
}

#[derive(Default)]
pub struct McpForm {
    pub editing: bool,
    pub slug: TextEdit,
    pub name: TextEdit,
    pub description: TextEdit,
    pub url: TextEdit,
    pub header: TextEdit,
    pub key: TextEdit,
    pub raw: bool,
    pub enabled: bool,
    pub has_key: bool,
    pub clear_key: bool,
}

impl McpForm {
    fn new() -> Self {
        Self {
            url: TextEdit::new("https://"),
            header: TextEdit::new("Authorization"),
            enabled: true,
            ..Self::default()
        }
    }

    fn edit(record: &CustomMcpServerRecord) -> Self {
        Self {
            editing: true,
            slug: TextEdit::new(record.slug.as_str()),
            name: TextEdit::new(record.name.as_str()),
            description: TextEdit::new(record.description.as_str()),
            url: TextEdit::new(record.url.as_str()),
            header: TextEdit::new(record.auth_header.as_str()),
            key: TextEdit::new(""),
            raw: record.auth_scheme == "raw",
            enabled: record.enabled,
            has_key: record.has_api_key,
            clear_key: false,
        }
    }
}

pub fn load_custom(app: &mut App, tx: &mut Tx) {
    remote::run(
        app,
        tx,
        inbox,
        |c| {
            remote::client(&c)?
                .list_custom_mcp_servers()
                .map_err(|e| e.to_string())
        },
        |a, _, result| a.ui.integrations.mcp.list = Some(result),
    );
}

fn custom(s: &App, k: &Kit) -> Vec<El> {
    let mcp = &s.ui.integrations.mcp;
    let mut head = col()
        .w_full()
        .gap(4.0)
        .child(widgets::section_title(k, "Custom MCP servers"))
        .child(note(
            k,
            "Connect your own remote HTTPS MCP endpoints with SSRF egress checks and write-only API keys. Tools appear under plugin.<slug>.<tool>.",
        ));
    if mcp.list.is_none() && s.session.credentials.is_some() {
        head = head.on_mount(load_custom);
    }
    let mut out = vec![head];
    if let Some(notice) = &mcp.notice {
        out.push(note(k, notice));
    }
    if let Some(error) = &mcp.error {
        out.push(parts::error(k, error));
    }
    match &mcp.list {
        None => out.push(note(k, "Loading your servers…")),
        Some(Err(error)) => {
            out.push(parts::error(k, error));
            out.push(parts::actions(vec![parts::button(
                k,
                "mcp-retry",
                "Try again",
                load_custom,
            )]));
        }
        Some(Ok(list)) if list.is_empty() => {
            out.push(note(k, "No custom servers yet."));
        }
        Some(Ok(list)) => {
            for record in list {
                out.push(server_row(k, record));
            }
        }
    }
    match &mcp.form {
        None => out.push(parts::actions(vec![parts::button(
            k,
            "mcp-add",
            "Add Server",
            |a, _| a.ui.integrations.mcp.form = Some(McpForm::new()),
        )])),
        Some(form) => out.extend(server_form(s, k, form)),
    }
    out
}

fn server_row(k: &Kit, record: &CustomMcpServerRecord) -> El {
    let (test, edit, remove) = (record.slug.clone(), record.clone(), record.slug.clone());
    col()
        .key(format!("mcp-{}", record.slug))
        .w_full()
        .gap(4.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(record.name.clone())
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(note(
                    k,
                    if record.enabled {
                        "Enabled"
                    } else {
                        "Disabled"
                    },
                ))
                .child(note(
                    k,
                    if record.has_api_key {
                        "Key saved"
                    } else {
                        "No key"
                    },
                )),
        )
        .child(note(k, &record.url))
        .child(parts::actions(vec![
            parts::button(
                k,
                &format!("mcp-test-{}", record.slug),
                "Test",
                move |a, tx| {
                    test_server(a, tx, test.clone());
                },
            ),
            parts::ghost(
                k,
                &format!("mcp-edit-{}", record.slug),
                "Edit",
                move |a, _| {
                    a.ui.integrations.mcp.form = Some(McpForm::edit(&edit));
                },
            ),
            parts::ghost(
                k,
                &format!("mcp-delete-{}", record.slug),
                "Delete",
                move |a, _| {
                    a.ui.integrations.confirm = Some(Confirm::DeleteMcp(remove.clone()));
                },
            ),
        ]))
}

fn test_server(app: &mut App, tx: &mut Tx, slug: String) {
    let mcp = &mut app.ui.integrations.mcp;
    mcp.notice = Some(format!("{slug}: testing…"));
    mcp.error = None;
    let name = slug.clone();
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            remote::client(&c)?
                .list_marketplace_plugin_tools(&slug)
                .map_err(|e| e.to_string())
        },
        move |a, _, result| {
            let mcp = &mut a.ui.integrations.mcp;
            match result {
                Ok(tools) => {
                    let names: Vec<&str> = tools.iter().take(8).map(|t| t.name.as_str()).collect();
                    mcp.notice = Some(format!(
                        "{name}: discovered {} tool(s): {}",
                        tools.len(),
                        names.join(", ")
                    ));
                }
                Err(error) => {
                    mcp.notice = None;
                    mcp.error = Some(format!("{name}: {error}"));
                }
            }
        },
    );
}

pub fn delete_server(app: &mut App, tx: &mut Tx, slug: String) {
    let name = slug.clone();
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            let client = remote::client(&c)?;
            client
                .delete_custom_mcp_server(&slug)
                .map_err(|e| e.to_string())?;
            client.list_custom_mcp_servers().map_err(|e| e.to_string())
        },
        move |a, _, result| {
            let mcp = &mut a.ui.integrations.mcp;
            match result {
                Ok(list) => {
                    mcp.list = Some(Ok(list));
                    mcp.error = None;
                    mcp.notice = Some(format!("Deleted custom MCP server '{name}'."));
                    a.session.refresh_marketplace();
                }
                Err(error) => mcp.error = Some(error),
            }
        },
    );
}

fn save_server(app: &mut App, tx: &mut Tx) {
    let mcp = &mut app.ui.integrations.mcp;
    let Some(form) = mcp.form.as_mut() else {
        return;
    };
    if mcp.busy {
        return;
    }
    let slug = form.slug.text.trim().to_owned();
    let url = form.url.text.trim().to_owned();
    if slug.is_empty() || form.name.text.trim().is_empty() || !url.starts_with("https://") {
        mcp.error = Some("A slug, a name and an https address are required.".to_owned());
        return;
    }
    let header = form.header.text.trim();
    let key = zeroize::Zeroizing::new(form.key.text.trim().to_owned());
    let body = CustomMcpServerSaveBody {
        slug: slug.clone(),
        name: form.name.text.trim().to_owned(),
        description: form.description.text.trim().to_owned(),
        url,
        auth_header: if header.is_empty() {
            "Authorization".to_owned()
        } else {
            header.to_owned()
        },
        auth_scheme: if form.raw { "raw" } else { "bearer" }.to_owned(),
        api_key: (!key.is_empty()).then(|| key.to_string()),
        clear_api_key: form.clear_key,
        enabled: form.enabled,
    };
    parts::wipe(&mut form.key);
    mcp.busy = true;
    mcp.error = None;
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            let client = remote::client(&c)?;
            client
                .save_custom_mcp_server(&body)
                .map_err(|e| e.to_string())?;
            client.list_custom_mcp_servers().map_err(|e| e.to_string())
        },
        move |a, _, result| {
            let mcp = &mut a.ui.integrations.mcp;
            mcp.busy = false;
            match result {
                Ok(list) => {
                    mcp.list = Some(Ok(list));
                    mcp.form = None;
                    mcp.notice = Some(format!("Saved custom MCP server '{slug}'."));
                    a.session.refresh_marketplace();
                }
                Err(error) => mcp.error = Some(error),
            }
        },
    );
}

fn server_form(s: &App, k: &Kit, form: &McpForm) -> Vec<El> {
    let busy = s.ui.integrations.mcp.busy;
    let mut out = vec![widgets::section_title(
        k,
        if form.editing {
            "Edit server"
        } else {
            "New server"
        },
    )];
    if form.editing {
        out.push(note(k, &format!("Slug: {}", form.slug.text)));
    } else {
        out.push(parts::input(
            k,
            "mcp-slug",
            "Slug",
            &form.slug,
            "my_server",
            |a| &mut a.ui.integrations.mcp.form.get_or_insert_default().slug,
        ));
    }
    out.push(parts::input(k, "mcp-name", "Name", &form.name, "", |a| {
        &mut a.ui.integrations.mcp.form.get_or_insert_default().name
    }));
    out.push(parts::input(
        k,
        "mcp-description",
        "Description",
        &form.description,
        "",
        |a| {
            &mut a
                .ui
                .integrations
                .mcp
                .form
                .get_or_insert_default()
                .description
        },
    ));
    out.push(parts::input(
        k,
        "mcp-url",
        "Address",
        &form.url,
        "https://mcp.example.invalid/mcp",
        |a| &mut a.ui.integrations.mcp.form.get_or_insert_default().url,
    ));
    out.push(parts::input(
        k,
        "mcp-header",
        "Key header",
        &form.header,
        "Authorization",
        |a| &mut a.ui.integrations.mcp.form.get_or_insert_default().header,
    ));
    let selected = Some(usize::from(form.raw));
    out.push(
        SegmentedControl::new(&["Bearer", "Raw value"], selected)
            .key("mcp-scheme")
            .label("How the key is sent")
            .fit()
            .on_pick(|a: &mut App, i, _| {
                if let Some(form) = a.ui.integrations.mcp.form.as_mut() {
                    form.raw = i == 1;
                }
            })
            .build(k),
    );
    out.push(parts::secret(
        k,
        "mcp-key",
        "API key",
        &form.key,
        if form.has_key {
            "Leave blank to keep the saved key"
        } else {
            "Optional"
        },
        s.ui.integrations.revealed.contains("mcp-key"),
        |a| &mut a.ui.integrations.mcp.form.get_or_insert_default().key,
        |a| a.ui.integrations.toggle("mcp-key"),
        save_server,
    ));
    if form.has_key {
        out.push(
            Checkbox::new(form.clear_key)
                .label("Remove the saved key")
                .on_toggle(|a: &mut App| {
                    if let Some(form) = a.ui.integrations.mcp.form.as_mut() {
                        form.clear_key = !form.clear_key;
                    }
                })
                .build(k),
        );
    }
    out.push(
        Checkbox::new(form.enabled)
            .label("Enabled")
            .on_toggle(|a: &mut App| {
                if let Some(form) = a.ui.integrations.mcp.form.as_mut() {
                    form.enabled = !form.enabled;
                }
            })
            .build(k),
    );
    out.push(parts::actions(vec![
        styled(
            k,
            "mcp-save",
            if form.editing {
                "Update Server"
            } else {
                "Save Server"
            },
            ButtonVariant::Neutral,
            busy,
            save_server,
        ),
        parts::ghost(k, "mcp-cancel", "Cancel", |a, _| {
            a.ui.integrations.mcp.form = None;
            a.ui.integrations.mcp.error = None;
        }),
    ]));
    out
}

// ---- MCP tool-schema integrity ---------------------------------------------

pub fn load_integrity(app: &mut App, tx: &mut Tx) {
    app.ui.integrations.integrity_busy = true;
    remote::run(
        app,
        tx,
        inbox,
        |c| {
            remote::client(&c)?
                .list_integrity()
                .map_err(|e| e.to_string())
        },
        |a, _, result| {
            let st = &mut a.ui.integrations;
            st.integrity_busy = false;
            st.integrity_loaded = true;
            match result {
                Ok(pins) => st.integrity_pins = Some(pins),
                Err(_) => st.integrity_pins = Some(Vec::new()),
            }
        },
    );
}

fn integrity_action(app: &mut App, tx: &mut Tx, id: String, action: &str) {
    app.ui.integrations.integrity_busy = true;
    let action = action.to_owned();
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            let client = remote::client(&c)?;
            match action.as_str() {
                "accept" => client
                    .accept_integrity_change(&id)
                    .map_err(|e| e.to_string())?,
                "block" => client.block_integrity_pin(&id).map_err(|e| e.to_string())?,
                "unblock" => client
                    .unblock_integrity_pin(&id)
                    .map_err(|e| e.to_string())?,
                _ => return Err("Unknown integrity action.".to_owned()),
            };
            client.list_integrity().map_err(|e| e.to_string())
        },
        |a, _, result| {
            let st = &mut a.ui.integrations;
            st.integrity_busy = false;
            if let Ok(pins) = result {
                st.integrity_pins = Some(pins);
            }
        },
    );
}

fn pin_tone(pin: &IntegrityPin) -> serabot_desktop::theme::Tone {
    use serabot_desktop::theme::Tone;
    if pin.is_blocked() {
        Tone::Danger
    } else if pin.is_changed() {
        Tone::Warn
    } else if pin.is_removed() {
        Tone::Muted
    } else {
        Tone::Ok
    }
}

fn pin_status_label(pin: &IntegrityPin) -> &str {
    if pin.is_blocked() {
        "Blocked"
    } else if pin.is_changed() {
        "Changed"
    } else if pin.is_removed() {
        "Removed"
    } else {
        "Pinned"
    }
}

fn short_hash(hash: &str) -> String {
    let end = hash.len().min(12);
    hash.get(..end).unwrap_or(hash).to_owned()
}

fn integrity_row(k: &Kit, pin: &IntegrityPin, busy: bool) -> El {
    let id = pin.id.clone();
    let tool = if pin.tool_name.is_empty() {
        "(unnamed tool)".to_owned()
    } else {
        pin.tool_name.clone()
    };
    let server = if pin.server_url.is_empty() {
        String::new()
    } else {
        format!(" · {}", pin.server_url)
    };
    let changed = pin.schemas_differ();
    let mut buttons = vec![parts::styled(
        k,
        &format!("integrity-diff-{id}"),
        "Diff",
        ButtonVariant::Ghost,
        busy,
        {
            let pin = pin.clone();
            move |a, _| a.ui.integrations.integrity_diff = Some(pin.clone())
        },
    )];
    if changed && !pin.is_blocked() {
        buttons.push(parts::styled(
            k,
            &format!("integrity-accept-{id}"),
            "Accept",
            ButtonVariant::Neutral,
            busy,
            {
                let id = id.clone();
                move |a, tx| integrity_action(a, tx, id.clone(), "accept")
            },
        ));
    }
    if pin.is_blocked() {
        buttons.push(parts::styled(
            k,
            &format!("integrity-unblock-{id}"),
            "Unblock",
            ButtonVariant::Neutral,
            busy,
            {
                let id = id.clone();
                move |a, tx| integrity_action(a, tx, id.clone(), "unblock")
            },
        ));
    } else {
        buttons.push(parts::styled(
            k,
            &format!("integrity-block-{id}"),
            "Block",
            ButtonVariant::Ghost,
            busy,
            {
                let id = id.clone();
                move |a, tx| integrity_action(a, tx, id.clone(), "block")
            },
        ));
    }
    col()
        .key(format!("integrity-{id}"))
        .w_full()
        .gap(4.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(tool)
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(chip(k, pin_tone(pin), pin_status_label(pin))),
        )
        .child(note(
            k,
            &format!("Schema hash: {}{server}", short_hash(&pin.schema_sha256)),
        ))
        .child(parts::actions(buttons))
}

fn integrity_section(s: &App, k: &Kit) -> Vec<El> {
    let st = &s.ui.integrations;
    let mut head = col()
        .w_full()
        .gap(4.0)
        .child(widgets::section_title(k, "MCP tool-schema integrity"))
        .child(note(
            k,
            "Every tool schema the server sees is hashed and pinned. When a schema drifts, review the diff and accept or block it.",
        ));
    if !st.integrity_loaded && s.session.credentials.is_some() {
        head = head.on_mount(load_integrity);
    }
    let mut out = vec![head];
    if st.integrity_busy {
        out.push(note(k, "Working…"));
    }
    match &st.integrity_pins {
        None => out.push(note(k, "Loading integrity pins…")),
        Some(pins) if pins.is_empty() => {
            out.push(note(k, "No tool schemas pinned yet."));
        }
        Some(pins) => {
            let changed = pins.iter().filter(|p| p.is_changed()).count();
            if changed > 0 {
                out.push(note(
                    k,
                    &format!("{changed} schema(s) changed since pinning."),
                ));
            }
            for pin in pins {
                out.push(integrity_row(k, pin, st.integrity_busy));
            }
        }
    }
    out
}

/// The schema diff dialog for the pin in `integrity_diff`.
pub fn integrity_dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some(pin) = s.ui.integrations.integrity_diff.clone() else {
        return;
    };
    let close: fn(&mut App) = |a| a.ui.integrations.integrity_diff = None;
    let pinned = if pin.schema_json.is_empty() {
        "(no pinned schema)".to_owned()
    } else {
        pin.schema_json.clone()
    };
    let last_seen = if pin.last_schema_json.is_empty() {
        "(no last-seen schema)".to_owned()
    } else {
        pin.last_schema_json.clone()
    };
    let content = vec![
        note(k, &format!("Tool: {}", pin.tool_name)),
        note(k, &format!("Server: {}", pin.server_url)),
        note(k, &format!("Status: {}", pin_status_label(&pin))),
        widgets::section_title(k, "Pinned schema"),
        text(pinned)
            .font(k.ty.small.mono())
            .color(k.c.text_muted)
            .wrap()
            .w_full(),
        widgets::section_title(k, "Last-seen schema"),
        text(last_seen)
            .font(k.ty.small.mono())
            .color(k.c.text_muted)
            .wrap()
            .w_full(),
    ];
    parts::dialog(
        k,
        layer,
        "integrity-diff",
        "Schema diff",
        content,
        None,
        close,
    );
}
