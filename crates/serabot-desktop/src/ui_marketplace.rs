//! The Marketplace tab and the plugin page (v0.37, merged into the
//! Integrations screen in v0.38). The tab is a grid of plugin cards with a
//! category filter; the page opens in the shared detail sheet. Install and
//! Enable stay off while a plugin cannot be called. Everything goes through
//! the session worker.
//!
//! Secrets: the server only says whether a field is "configured". The setup
//! form's input is masked, lives in this component only, is moved into the
//! request when sent and wiped, and is never shown again.

use crate::ui::{BrandLogo, Icon};
use crate::ui_integrations::IntegrationCard;
use crate::ui_mcp_accounts::{AccountsSection, ToolsSection};
use crate::ui_widgets::{SecretField, StatusChip};
use dioxus::prelude::*;
use serabot_desktop::integrations::{plugin_entry, plugin_tone};
use serabot_desktop::marketplace::{
    self, ConfigField, IntegrityPin, PluginAction, PluginDetail, PluginSummary, StatusFilter,
};
use serabot_desktop::session::Session;
use serabot_desktop::theme::Tone;
use zeroize::Zeroizing;

/// One setup field: its state (set or not), a hint, and a masked input.
#[component]
fn FieldRow(field: ConfigField, value: Signal<String>, session: Signal<Session>) -> Element {
    let mut session = session;
    let label = if field.label.is_empty() {
        field.id.clone()
    } else {
        field.label.clone()
    };
    let docs = field
        .docs_url
        .clone()
        .filter(|url| marketplace::safe_link(url));
    rsx! {
        div { class: "mp-field",
            div { class: "mp-field-head",
                span { class: "mp-field-label", "{label}" }
                if field.configured {
                    StatusChip { tone: Tone::Ok, text: "Configured".to_owned() }
                } else {
                    StatusChip { tone: Tone::Warn, text: "Not set".to_owned() }
                }
            }
            if !field.hint.is_empty() {
                p { class: "tiny", "{field.hint}" }
            }
            SecretField {
                value,
                label: label.clone(),
                placeholder: if field.configured {
                    "Paste a new value to replace it".to_owned()
                } else {
                    "Paste the value".to_owned()
                },
            }
            if let Some(url) = docs {
                button {
                    class: "btn ghost sm mp-link",
                    r#type: "button",
                    onclick: move |_| session.write().open_in_browser(url.clone()),
                    Icon { name: "external", size: 14 }
                    "Where do I find this?"
                }
            }
        }
    }
}

/// The setup form of one plugin. Keyed by plugin, so switching plugin starts
/// with empty inputs.
#[component]
fn ConfigForm(session: Signal<Session>, slug: String, fields: Vec<ConfigField>) -> Element {
    let mut session = session;
    let mut problem = use_signal(|| Option::<String>::None);
    let signals: Vec<(String, Signal<String>)> = use_hook({
        let fields = fields.clone();
        move || {
            fields
                .iter()
                .map(|field| (field.id.clone(), Signal::new(String::new())))
                .collect()
        }
    });
    let busy = session.read().marketplace_busy;
    let rows: Vec<(ConfigField, Signal<String>)> = fields
        .iter()
        .cloned()
        .zip(signals.iter().map(|(_, signal)| *signal))
        .collect();
    rsx! {
        div { class: "mp-config",
            h3 { class: "mp-section-title", "Setup" }
            p { class: "tiny",
                "Values are sent to the server and kept in your private storage. They are never shown again here."
            }
            for (field, value) in rows {
                FieldRow { key: "{field.id}", field, value, session }
            }
            if let Some(message) = problem() {
                p { class: "tiny mp-problem", role: "alert", "{message}" }
            }
            div { class: "row-actions",
                button {
                    class: "btn primary sm",
                    r#type: "button",
                    disabled: busy,
                    onclick: {
                        let slug = slug.clone();
                        let fields = fields.clone();
                        move |_| {
                            // Move the typed text out of the inputs (no copies).
                            let mut taken: Vec<(String, Zeroizing<String>)> = signals
                                .iter()
                                .map(|(id, signal)| {
                                    let mut guard = signal.write_unchecked();
                                    (id.clone(), Zeroizing::new(std::mem::take(&mut *guard)))
                                })
                                .collect();
                            let refs: Vec<&ConfigField> = fields.iter().collect();
                            let checked = marketplace::config_values(&refs, |id| {
                                taken
                                    .iter()
                                    .find(|(key, _)| key == id)
                                    .map(|(_, value)| value.as_str())
                                    .unwrap_or("")
                            });
                            match checked {
                                Ok(values) => {
                                    problem.set(None);
                                    session.write().save_plugin_config(slug.clone(), values);
                                }
                                Err(message) => {
                                    // Give the text back so nothing typed is lost.
                                    for ((_, signal), (_, value)) in signals.iter().zip(taken.iter_mut()) {
                                        *signal.write_unchecked() = std::mem::take(&mut **value);
                                    }
                                    problem.set(Some(message));
                                }
                            }
                        }
                    },
                    "Save"
                }
            }
        }
    }
}

#[component]
fn PluginPage(session: Signal<Session>, detail: PluginDetail) -> Element {
    let mut session = session;
    let mut confirming = use_signal(|| false);
    let busy = session.read().marketplace_busy;
    let error = session.read().state.marketplace_error.clone();
    let state = detail.state();
    let slug = detail.plugin.slug.clone();
    let actions = marketplace::actions_for(&detail);
    let fields: Vec<ConfigField> = detail.fields().into_iter().cloned().collect();
    let links: Vec<(&str, String)> = [
        ("Website", detail.plugin.website_url.clone()),
        ("Privacy", detail.plugin.privacy_policy_url.clone()),
        ("Terms", detail.plugin.terms_url.clone()),
    ]
    .into_iter()
    .filter_map(|(label, url)| {
        url.filter(|url| marketplace::safe_link(url))
            .map(|url| (label, url))
    })
    .collect();
    let block = detail.activation_block();
    rsx! {
        div { class: "mp-sheet-scrim", onclick: move |_| session.write().close_plugin() }
        aside {
            class: "mp-sheet",
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "{detail.plugin.name}",
            tabindex: "0",
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    if confirming() {
                        confirming.set(false);
                    } else {
                        session.write().close_plugin();
                    }
                }
            },
            div { class: "mp-sheet-head",
                div { class: "mp-head",
                    BrandLogo { brand: detail.plugin.slug.clone(), size: 40 }
                    div {
                        h2 { class: "mp-sheet-title", "{detail.plugin.name}" }
                        if !detail.plugin.tagline.is_empty() {
                            p { class: "muted", "{detail.plugin.tagline}" }
                        }
                    }
                }
                button {
                    class: "icon-btn",
                    r#type: "button",
                    title: "Close",
                    "aria-label": "Close",
                    autofocus: !confirming(),
                    onclick: move |_| session.write().close_plugin(),
                    Icon { name: "x", size: 16 }
                }
            }
            div { class: "mp-sheet-body",
                div { class: "mp-status-line",
                    StatusChip { tone: plugin_tone(state), text: state.label().to_owned() }
                    if !detail.plugin.category.is_empty() {
                        span { class: "chip muted", "{detail.plugin.category}" }
                    }
                    if !detail.plugin.version.is_empty() {
                        span { class: "tiny", "v{detail.plugin.version}" }
                    }
                }
                if let Some(message) = error {
                    div { class: "banner err mp-soon", role: "alert", span { "{message}" } }
                }
                if let Some(reason) = block {
                    div { class: "banner info mp-soon", role: "status",
                        span { "{reason.message()}" }
                    }
                }
                if !detail.plugin.description.is_empty() {
                    p { class: "mp-description", "{detail.plugin.description}" }
                }
                if !detail.plugin.prompts.is_empty() {
                    h3 { class: "mp-section-title", "Example prompts" }
                    p { class: "tiny", "Ideas for what to ask once the plugin is installed and signed in." }
                    ul { class: "mp-prompts",
                        for prompt in detail.plugin.prompts.iter().cloned() {
                            li { key: "{prompt.id}{prompt.text}", "{prompt.text}" }
                        }
                    }
                }
                if !detail.plugin.permissions.egress.is_empty() {
                    h3 { class: "mp-section-title", "Sites it can reach" }
                    div { class: "mp-egress",
                        for host in detail.plugin.permissions.egress.iter().cloned() {
                            span { key: "{host}", class: "chip mono", "{host}" }
                        }
                    }
                }
                if !links.is_empty() {
                    div { class: "mp-links",
                        for (label, url) in links {
                            button {
                                key: "{label}",
                                class: "btn ghost sm mp-link",
                                r#type: "button",
                                onclick: move |_| session.write().open_in_browser(url.clone()),
                                Icon { name: "external", size: 14 }
                                "{label}"
                            }
                        }
                    }
                }
                if block.is_none() && detail.installed() && !fields.is_empty() {
                    ConfigForm { key: "{slug}", session, slug: slug.clone(), fields }
                }
                if block.is_none() && detail.installed() && detail.uses_oauth() {
                    AccountsSection { key: "accounts-{slug}", session, detail: detail.clone() }
                }
                if block.is_none() && detail.installed() && detail.fully_configured() && detail.signed_in() {
                    ToolsSection { key: "tools-{slug}", session, slug: slug.clone() }
                }
                if confirming() {
                    div { class: "mp-confirm", role: "alertdialog", "aria-label": "Confirm uninstall",
                        p { "Uninstall {detail.plugin.name}? Its saved values are removed." }
                        div { class: "row-actions",
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                autofocus: true,
                                onclick: move |_| confirming.set(false),
                                "Cancel"
                            }
                            button {
                                class: "btn danger sm",
                                r#type: "button",
                                disabled: busy,
                                onclick: {
                                    let slug = slug.clone();
                                    move |_| {
                                        confirming.set(false);
                                        session.write().plugin_action(slug.clone(), PluginAction::Uninstall);
                                    }
                                },
                                "Uninstall"
                            }
                        }
                    }
                } else if !actions.is_empty() {
                    div { class: "mp-actions",
                        for action in actions {
                            button {
                                key: "{action.label()}",
                                r#type: "button",
                                class: match action {
                                    PluginAction::Install | PluginAction::Enable => "btn primary",
                                    PluginAction::Disable => "btn",
                                    PluginAction::Uninstall => "btn danger",
                                },
                                disabled: busy,
                                onclick: {
                                    let slug = slug.clone();
                                    move |_| {
                                        if action == PluginAction::Uninstall {
                                            confirming.set(true);
                                        } else {
                                            session.write().plugin_action(slug.clone(), action);
                                        }
                                    }
                                },
                                "{action.label()}"
                            }
                        }
                        if busy {
                            span { class: "tiny", role: "status", "Working\u{2026}" }
                            span { class: "spinner", "aria-hidden": "true" }
                        }
                    }
                }
            }
        }
    }
}

/// The Marketplace tab's body: the catalogue as cards, with a category filter.
/// The search box above the tabs is shared, and comes in as `query`.
#[component]
pub fn MarketplaceTab(session: Signal<Session>, query: Signal<String>) -> Element {
    let mut category = use_signal(String::new);
    let mut status_filter = use_signal(|| StatusFilter::All);
    let (plugins, loaded, unavailable, error, connected) = {
        let state = session.read();
        (
            state.state.marketplace.clone(),
            state.state.marketplace_loaded,
            state.state.marketplace_unavailable,
            state.state.marketplace_error.clone(),
            state.state.connected,
        )
    };
    let mut session = session;
    let categories = marketplace::category_counts(&plugins);
    let total_plugins = plugins.len();
    let shown: Vec<PluginSummary> =
        marketplace::filter_plugins_with_status(&plugins, &query(), &category(), status_filter())
            .into_iter()
            .cloned()
            .collect();
    let filtering = !query().trim().is_empty()
        || !category().is_empty()
        || status_filter() != StatusFilter::All;
    rsx! {
        if unavailable {
            div { class: "empty compact", role: "status",
                h3 { class: "empty-title", "Marketplace unavailable on this server" }
                p { class: "empty-text", "This server does not expose a plugin catalog yet. Update the server, then check again." }
                button {
                    class: "btn sm",
                    r#type: "button",
                    onclick: move |_| session.write().refresh_marketplace(),
                    "Check again"
                }
            }
        } else if !connected && !loaded {
            div { class: "empty compact", role: "status",
                h3 { class: "empty-title", "Sign in to view plugins" }
                p { class: "empty-text", "The plugin catalog loads once your SeraBot session is connected." }
            }
        } else if !loaded && error.is_none() {
            crate::ui_integrations::SkeletonGrid { label: "Loading plugins", count: 8 }
        } else if let (false, Some(message)) = (loaded, error.clone()) {
            div { class: "banner err", role: "alert",
                span { class: "grow", "{message}" }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: move |_| session.write().refresh_marketplace(),
                    "Retry"
                }
            }
        } else {
            if !marketplace::RUNTIME_CALLS_PLUGINS {
                div { class: "banner info mp-soon", role: "status",
                    span { "{marketplace::COMING_SOON}" }
                }
            }
            if let Some(message) = error.clone() {
                div { class: "banner err", role: "alert",
                    span { class: "grow", "{message}" }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        onclick: move |_| session.write().refresh_marketplace(),
                        "Retry"
                    }
                }
            }
            if plugins.is_empty() {
                div { class: "empty compact",
                    h3 { class: "empty-title", "No plugins in this catalog yet" }
                    p { class: "empty-text", "Ask your server admin to add plugins to the catalog." }
                }
            } else {
                div { class: "mp-toolbar",
                    if !categories.is_empty() {
                        div { class: "seg", role: "group", "aria-label": "Category",
                            button {
                                class: if category().is_empty() { "seg-btn active" } else { "seg-btn" },
                                r#type: "button",
                                "aria-pressed": if category().is_empty() { "true" } else { "false" },
                                onclick: move |_| category.set(String::new()),
                                "All ({total_plugins})"
                            }
                            for (name, count) in categories.clone() {
                                button {
                                    key: "{name}",
                                    r#type: "button",
                                    class: if category().eq_ignore_ascii_case(&name) { "seg-btn active" } else { "seg-btn" },
                                    "aria-pressed": if category().eq_ignore_ascii_case(&name) { "true" } else { "false" },
                                    onclick: {
                                        let name = name.clone();
                                        move |_| category.set(name.clone())
                                    },
                                    "{name} ({count})"
                                }
                            }
                        }
                    }
                    div { class: "seg", role: "group", "aria-label": "Status",
                        for filter_opt in [StatusFilter::All, StatusFilter::Installed, StatusFilter::Available] {
                            button {
                                key: "{filter_opt.label()}",
                                r#type: "button",
                                class: if status_filter() == filter_opt { "seg-btn active" } else { "seg-btn" },
                                "aria-pressed": if status_filter() == filter_opt { "true" } else { "false" },
                                onclick: move |_| status_filter.set(filter_opt),
                                "{filter_opt.label()}"
                            }
                        }
                    }
                    if filtering {
                        span { class: "tiny muted", role: "status", "{shown.len()} shown" }
                    }
                }
                if shown.is_empty() {
                    div { class: "empty compact",
                        h3 { class: "empty-title", "No plugins match" }
                        p { class: "empty-text", "Try clearing your search or changing the category and status filters." }
                        if filtering {
                            button {
                                class: "btn sm",
                                r#type: "button",
                                onclick: move |_| {
                                    query.set(String::new());
                                    category.set(String::new());
                                    status_filter.set(StatusFilter::All);
                                },
                                "Clear filters"
                            }
                        }
                    }
                } else {
                    div { class: "mp-grid", role: "list", "aria-label": "Plugins",
                        for plugin in shown {
                            div { key: "{plugin.slug}", role: "listitem",
                                IntegrationCard { session, entry: plugin_entry(&plugin) }
                            }
                        }
                    }
                }
            }
            CustomMcpSection { session }
            IntegritySection { session }
        }
    }
}

async fn run_mcp_job<T, F>(session: Signal<Session>, job: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(std::sync::Arc<serabot_desktop::worker::Credentials>) -> Result<T, String>
        + Send
        + 'static,
{
    let creds = session.read().credentials.clone();
    let Some(creds) = creds else {
        return Err("Not signed in.".into());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    if let Err(err) = std::thread::Builder::new()
        .name("serabot-custom-mcp".into())
        .spawn(move || {
            let _ = tx.send(job(creds));
        })
    {
        return Err(format!("Could not start request thread: {err}"));
    }
    rx.await
        .map_err(|_| "Request thread exited unexpectedly.".to_owned())?
}

fn mcp_client(
    creds: &serabot_desktop::worker::Credentials,
) -> Result<serabot_desktop::ApiClient, String> {
    serabot_desktop::ApiClient::new(creds.endpoint.clone(), creds.token.clone())
        .map_err(|e| e.to_string())
}

#[component]
fn CustomMcpSection(session: Signal<Session>) -> Element {
    let mut session = session;
    let mut servers = use_signal(Vec::<serabot_desktop::CustomMcpServerRecord>::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut editing_slug = use_signal(|| Option::<String>::None);

    let mut form_slug = use_signal(String::new);
    let mut form_name = use_signal(String::new);
    let mut form_desc = use_signal(String::new);
    let mut form_url = use_signal(|| "https://".to_owned());
    let mut form_header = use_signal(|| "Authorization".to_owned());
    let mut form_scheme = use_signal(|| "bearer".to_owned());
    let form_key = use_signal(String::new);
    let mut form_clear_key = use_signal(|| false);
    let mut form_enabled = use_signal(|| true);
    let mut probe_result = use_signal(|| Option::<String>::None);

    let mut load_servers = move || {
        busy.set(true);
        spawn(async move {
            let res = run_mcp_job(session, |c| {
                mcp_client(&c)?
                    .list_custom_mcp_servers()
                    .map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            match res {
                Ok(list) => {
                    servers.set(list);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    use_hook(load_servers);

    let mut reset_form = move || {
        editing_slug.set(None);
        form_slug.set(String::new());
        form_name.set(String::new());
        form_desc.set(String::new());
        form_url.set("https://".into());
        form_header.set("Authorization".into());
        form_scheme.set("bearer".into());
        {
            let mut guard = form_key.write_unchecked();
            *guard = String::new();
        }
        form_clear_key.set(false);
        form_enabled.set(true);
        probe_result.set(None);
        error.set(None);
        notice.set(None);
    };

    let list = servers.read().clone();
    let is_busy = *busy.read();
    let is_editing = editing_slug.read().clone();

    rsx! {
        div { class: "card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Custom HTTPS MCP Servers" }
                    p { class: "settings-card-desc",
                        "Connect your own remote HTTPS MCP endpoints with SSRF egress checks and write-only API keys. Tools appear under plugin.<slug>.<tool>."
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: is_busy,
                        onclick: move |_| load_servers(),
                        Icon { name: "refresh", size: 13 }
                        "Refresh"
                    }
                    button {
                        class: "btn sm",
                        r#type: "button",
                        onclick: move |_| reset_form(),
                        Icon { name: "plus", size: 13 }
                        "Add Server"
                    }
                }
            }
            if let Some(msg) = error.read().as_ref() {
                div { class: "banner err", role: "alert", "{msg}" }
            }
            if let Some(msg) = notice.read().as_ref() {
                div { class: "banner ok", role: "status", "{msg}" }
            }
            if let Some(probe) = probe_result.read().as_ref() {
                div { class: "banner info", role: "status", "{probe}" }
            }
            if list.is_empty() {
                p { class: "hint", "No custom HTTPS MCP servers registered yet." }
            } else {
                div { class: "roster", role: "list",
                    for srv in list {
                        {
                            let srv_edit = srv.clone();
                            let slug_test = srv.slug.clone();
                            let slug_del = srv.slug.clone();
                            rsx! {
                                div { key: "{srv.slug}", class: "roster-row", role: "listitem",
                                    div { class: "thread-copy",
                                        span { class: "thread-title",
                                            "{srv.name} "
                                            span { class: "chip muted mono", "{srv.slug}" }
                                        }
                                        span { class: "thread-meta mono",
                                            "{srv.url} · "
                                            if srv.has_api_key { "key set" } else { "no key" }
                                            " · "
                                            if srv.enabled { "enabled" } else { "disabled" }
                                        }
                                    }
                                    button {
                                        class: "btn ghost sm",
                                        r#type: "button",
                                        disabled: is_busy,
                                        onclick: move |_| {
                                            let slug = slug_test.clone();
                                            busy.set(true);
                                            error.set(None);
                                            probe_result.set(None);
                                            spawn(async move {
                                                let slug_req = slug.clone();
                                                let res = run_mcp_job(session, move |c| {
                                                    mcp_client(&c)?
                                                        .list_marketplace_plugin_tools(&slug_req)
                                                        .map_err(|e| e.to_string())
                                                })
                                                .await;
                                                busy.set(false);
                                                match res {
                                                    Ok(tools) => {
                                                        let names: Vec<String> = tools
                                                            .iter()
                                                            .take(8)
                                                            .map(|t| t.name.clone())
                                                            .collect();
                                                        probe_result.set(Some(format!(
                                                            "{slug}: discovered {} tool(s){}",
                                                            tools.len(),
                                                            if names.is_empty() {
                                                                String::new()
                                                            } else {
                                                                format!(": {}", names.join(", "))
                                                            }
                                                        )));
                                                    }
                                                    Err(e) => error.set(Some(e)),
                                                }
                                            });
                                        },
                                        "Test"
                                    }
                                    button {
                                        class: "btn ghost sm",
                                        r#type: "button",
                                        onclick: move |_| {
                                            editing_slug.set(Some(srv_edit.slug.clone()));
                                            form_slug.set(srv_edit.slug.clone());
                                            form_name.set(srv_edit.name.clone());
                                            form_desc.set(srv_edit.description.clone());
                                            form_url.set(srv_edit.url.clone());
                                            form_header.set(srv_edit.auth_header.clone());
                                            form_scheme.set(srv_edit.auth_scheme.clone());
                                            {
                                                let mut guard = form_key.write_unchecked();
                                                *guard = String::new();
                                            }
                                            form_clear_key.set(false);
                                            form_enabled.set(srv_edit.enabled);
                                            probe_result.set(None);
                                            error.set(None);
                                            notice.set(None);
                                        },
                                        "Edit"
                                    }
                                    button {
                                        class: "btn ghost sm",
                                        r#type: "button",
                                        disabled: is_busy,
                                        title: "Delete custom MCP server",
                                        onclick: move |_| {
                                            let slug = slug_del.clone();
                                            busy.set(true);
                                            error.set(None);
                                            notice.set(None);
                                            spawn(async move {
                                                let slug_req = slug.clone();
                                                let res = run_mcp_job(session, move |c| {
                                                    mcp_client(&c)?
                                                        .delete_custom_mcp_server(&slug_req)
                                                        .map_err(|e| e.to_string())
                                                })
                                                .await;
                                                match res {
                                                    Ok(()) => {
                                                        if editing_slug.read().as_deref() == Some(slug.as_str()) {
                                                            editing_slug.set(None);
                                                        }
                                                        if let Ok(next) = run_mcp_job(session, |c| {
                                                            mcp_client(&c)?
                                                                .list_custom_mcp_servers()
                                                                .map_err(|e| e.to_string())
                                                        })
                                                        .await
                                                        {
                                                            servers.set(next);
                                                        }
                                                        busy.set(false);
                                                        notice.set(Some(format!("Deleted custom MCP server '{slug}'.")));
                                                        session.write().refresh_marketplace();
                                                    }
                                                    Err(e) => {
                                                        busy.set(false);
                                                        error.set(Some(e));
                                                    }
                                                }
                                            });
                                        },
                                        Icon { name: "trash", size: 13 }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "stack",
                div { class: "wf-editor-grid",
                    label { class: "wf-field",
                        span { class: "wf-field-label", "Slug" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            disabled: is_editing.is_some(),
                            placeholder: "my_crm",
                            value: "{form_slug}",
                            oninput: move |e| form_slug.set(e.value()),
                        }
                    }
                    label { class: "wf-field",
                        span { class: "wf-field-label", "Display name" }
                        input {
                            class: "input",
                            r#type: "text",
                            placeholder: "My CRM MCP",
                            value: "{form_name}",
                            oninput: move |e| form_name.set(e.value()),
                        }
                    }
                    label { class: "wf-field",
                        span { class: "wf-field-label", "Auth header" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            placeholder: "Authorization",
                            value: "{form_header}",
                            oninput: move |e| form_header.set(e.value()),
                        }
                    }
                    label { class: "wf-field",
                        span { class: "wf-field-label", "Auth scheme" }
                        select {
                            class: "select",
                            value: "{form_scheme}",
                            onchange: move |e| form_scheme.set(e.value()),
                            option { value: "bearer", selected: *form_scheme.read() == "bearer", "Bearer token" }
                            option { value: "raw", selected: *form_scheme.read() == "raw", "Raw header value" }
                        }
                    }
                }
                label { class: "wf-field",
                    span { class: "wf-field-label", "HTTPS Endpoint URL" }
                    input {
                        class: "input mono",
                        r#type: "url",
                        placeholder: "https://mcp.example.invalid/mcp",
                        value: "{form_url}",
                        oninput: move |e| form_url.set(e.value()),
                    }
                }
                label { class: "wf-field",
                    span { class: "wf-field-label", "Description (optional)" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "Internal CRM tools over HTTPS MCP",
                        value: "{form_desc}",
                        oninput: move |e| form_desc.set(e.value()),
                    }
                }
                SecretField {
                    value: form_key,
                    label: "API Key (write-only; leave blank to keep unchanged)".to_owned(),
                    placeholder: "Paste token / key".to_owned(),
                }
                div { class: "row",
                    label { class: "wf-toggle",
                        input {
                            r#type: "checkbox",
                            checked: *form_enabled.read(),
                            onchange: move |e| form_enabled.set(e.checked()),
                        }
                        span { "Enabled" }
                    }
                    if is_editing.is_some() {
                        label { class: "wf-toggle",
                            input {
                                r#type: "checkbox",
                                checked: *form_clear_key.read(),
                                onchange: move |e| form_clear_key.set(e.checked()),
                            }
                            span { "Clear stored API key" }
                        }
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: is_busy,
                        onclick: move |_| {
                            let raw_key = {
                                let mut guard = form_key.write_unchecked();
                                Zeroizing::new(std::mem::take(&mut *guard))
                            };
                            let key_opt = {
                                let trimmed = raw_key.trim();
                                (!trimmed.is_empty()).then(|| trimmed.to_owned())
                            };
                            let body = serabot_desktop::CustomMcpServerSaveBody {
                                slug: form_slug.read().trim().to_owned(),
                                name: form_name.read().trim().to_owned(),
                                description: form_desc.read().trim().to_owned(),
                                url: form_url.read().trim().to_owned(),
                                auth_header: form_header.read().trim().to_owned(),
                                auth_scheme: form_scheme.read().trim().to_owned(),
                                api_key: key_opt,
                                clear_api_key: *form_clear_key.read(),
                                enabled: *form_enabled.read(),
                            };
                            busy.set(true);
                            error.set(None);
                            notice.set(None);
                            spawn(async move {
                                let res = run_mcp_job(session, move |c| {
                                    mcp_client(&c)?
                                        .save_custom_mcp_server(&body)
                                        .map_err(|e| e.to_string())
                                })
                                .await;
                                match res {
                                    Ok(saved) => {
                                        editing_slug.set(Some(saved.slug.clone()));
                                        form_clear_key.set(false);
                                        if let Ok(next) = run_mcp_job(session, |c| {
                                            mcp_client(&c)?
                                                .list_custom_mcp_servers()
                                                .map_err(|e| e.to_string())
                                        })
                                        .await
                                        {
                                            servers.set(next);
                                        }
                                        busy.set(false);
                                        notice.set(Some(format!("Saved custom MCP server '{}'.", saved.slug)));
                                        session.write().refresh_marketplace();
                                    }
                                    Err(e) => {
                                        busy.set(false);
                                        error.set(Some(e));
                                    }
                                }
                            });
                        },
                        Icon { name: "check", size: 13 }
                        if is_editing.is_some() { "Update Server" } else { "Save Server" }
                    }
                }
            }
        }
    }
}

/// The tone and word for one pin's status: pinned (ok), changed (warn),
/// blocked (danger), removed or anything unknown (muted, so a newer server
/// never breaks this client).
fn integrity_status(status: &str) -> (Tone, String) {
    match status {
        "pinned" => (Tone::Ok, "Pinned".to_owned()),
        "changed" => (Tone::Warn, "Changed".to_owned()),
        "blocked" => (Tone::Danger, "Blocked".to_owned()),
        "removed" => (Tone::Muted, "Removed".to_owned()),
        other => (
            Tone::Muted,
            if other.is_empty() {
                "Unknown".to_owned()
            } else {
                other.to_owned()
            },
        ),
    }
}

/// "abcdef123456…" — enough to tell two SHA-256 hashes apart at a glance.
fn short_hash(hash: &str) -> String {
    let trimmed = hash.trim();
    let prefix: String = trimmed.chars().take(12).collect();
    if trimmed.chars().count() > 12 {
        format!("{prefix}\u{2026}")
    } else {
        prefix
    }
}

/// Pretty-prints a schema body when it is valid JSON; raw text otherwise.
fn pretty_schema(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "(no schema body)".to_owned();
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| trimmed.to_owned()),
        Err(_) => trimmed.to_owned(),
    }
}

/// One timestamp as "YYYY-MM-DD HH:MM", the short form used elsewhere.
fn short_when(at: &str) -> String {
    at.get(..16).unwrap_or(at).replace('T', " ")
}

/// Tool-schema integrity pins (0.75.6 Pillar 4): every marketplace MCP tool
/// schema the server pinned for this member, with the status that falls out
/// of comparing the pinned hash against the last one seen. A changed schema
/// stays flagged until the member accepts it or blocks the tool; a blocked
/// tool is denied by the gateway until it is unblocked.
#[component]
fn IntegritySection(session: Signal<Session>) -> Element {
    let mut pins = use_signal(Vec::<IntegrityPin>::new);
    let mut loaded = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| Option::<String>::None);
    let mut notice = use_signal(|| Option::<String>::None);
    let mut diff_pin = use_signal(|| Option::<IntegrityPin>::None);

    let mut load_pins = move || {
        busy.set(true);
        spawn(async move {
            let res = run_mcp_job(session, |c| {
                mcp_client(&c)?.list_integrity().map_err(|e| e.to_string())
            })
            .await;
            busy.set(false);
            loaded.set(true);
            match res {
                Ok(list) => {
                    pins.set(list);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    use_hook(load_pins);

    // One accept/block/unblock decision, then reload the list.
    let mut act = move |id: String, leaf: &'static str, done: &'static str| {
        busy.set(true);
        error.set(None);
        notice.set(None);
        spawn(async move {
            let id_req = id.clone();
            let res = run_mcp_job(session, move |c| {
                let client = mcp_client(&c)?;
                match leaf {
                    "accept" => client.accept_integrity_change(&id_req),
                    "block" => client.block_integrity_pin(&id_req),
                    _ => client.unblock_integrity_pin(&id_req),
                }
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(_) => {
                    if let Ok(next) = run_mcp_job(session, |c| {
                        mcp_client(&c)?.list_integrity().map_err(|e| e.to_string())
                    })
                    .await
                    {
                        pins.set(next);
                    }
                    busy.set(false);
                    notice.set(Some(done.to_owned()));
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(e));
                }
            }
        });
    };

    let list = pins.read().clone();
    let is_busy = *busy.read();
    let is_loaded = *loaded.read();
    let diff = diff_pin.read().clone();

    rsx! {
        div { class: "card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Tool-Schema Integrity" }
                    p { class: "settings-card-desc",
                        "Every marketplace MCP tool schema is pinned on first sight. When a server changes a schema, the change stays flagged here until you accept it or block the tool."
                    }
                }
                div { class: "row-actions",
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: is_busy,
                        onclick: move |_| load_pins(),
                        Icon { name: "refresh", size: 13 }
                        "Refresh"
                    }
                }
            }
            if let Some(msg) = error.read().as_ref() {
                div { class: "banner err", role: "alert", "{msg}" }
            }
            if let Some(msg) = notice.read().as_ref() {
                div { class: "banner ok", role: "status", "{msg}" }
            }
            if !is_loaded && is_busy {
                div { class: "row", role: "status", "aria-busy": "true",
                    span { class: "spinner", "aria-hidden": "true" }
                    span { class: "muted", "Loading integrity pins\u{2026}" }
                }
            } else if list.is_empty() {
                p { class: "hint",
                    "No tool schemas pinned yet. Pins appear once an installed MCP server's tools have been listed."
                }
            } else {
                div { class: "roster", role: "list", "aria-label": "Tool-schema integrity pins",
                    for pin in list {
                        {
                            let (tone, label) = integrity_status(&pin.status);
                            let pin_diff = pin.clone();
                            let id_accept = pin.id.clone();
                            let id_block = pin.id.clone();
                            let id_unblock = pin.id.clone();
                            let changed = pin.is_changed();
                            let blocked = pin.is_blocked();
                            let removed = pin.is_removed();
                            rsx! {
                                div { key: "{pin.id}", class: "roster-row", role: "listitem",
                                    div { class: "thread-copy",
                                        span { class: "thread-title",
                                            span { class: "chip mono",
                                                if pin.tool_name.is_empty() { "(unnamed tool)" } else { "{pin.tool_name}" }
                                            }
                                            StatusChip { tone, text: label }
                                        }
                                        span { class: "thread-meta",
                                            "{pin.server_url} · pinned {short_hash(&pin.schema_sha256)} · last seen {short_hash(&pin.last_schema_sha256)}"
                                        }
                                        if !pin.pinned_at.is_empty() || !pin.last_seen_at.is_empty() {
                                            span { class: "thread-meta",
                                                if !pin.pinned_at.is_empty() {
                                                    "pinned {short_when(&pin.pinned_at)}"
                                                }
                                                if !pin.pinned_at.is_empty() && !pin.last_seen_at.is_empty() {
                                                    " · "
                                                }
                                                if !pin.last_seen_at.is_empty() {
                                                    "seen {short_when(&pin.last_seen_at)}"
                                                }
                                            }
                                        }
                                    }
                                    div { class: "row-actions",
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: is_busy,
                                            onclick: move |_| diff_pin.set(Some(pin_diff.clone())),
                                            Icon { name: "code", size: 13 }
                                            "Diff"
                                        }
                                        if changed {
                                            button {
                                                class: "btn primary sm",
                                                r#type: "button",
                                                disabled: is_busy,
                                                onclick: move |_| act(id_accept.clone(), "accept", "Schema change accepted; the tool is re-pinned."),
                                                Icon { name: "check", size: 13 }
                                                "Accept change"
                                            }
                                        }
                                        if blocked {
                                            button {
                                                class: "btn sm",
                                                r#type: "button",
                                                disabled: is_busy,
                                                onclick: move |_| act(id_unblock.clone(), "unblock", "Tool unblocked."),
                                                "Unblock"
                                            }
                                        } else if !removed {
                                            button {
                                                class: "btn danger sm",
                                                r#type: "button",
                                                disabled: is_busy,
                                                onclick: move |_| act(id_block.clone(), "block", "Tool blocked until it is reviewed."),
                                                "Block tool"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(pin) = diff {
            {
                let (tone, label) = integrity_status(&pin.status);
                let pinned_body = pretty_schema(&pin.schema_json);
                let seen_body = pretty_schema(&pin.last_schema_json);
                rsx! {
                    div { class: "mp-sheet-scrim", onclick: move |_| diff_pin.set(None) }
                    aside {
                        class: "mp-sheet",
                        role: "dialog",
                        "aria-modal": "true",
                        "aria-label": "Schema diff",
                        tabindex: "0",
                        onkeydown: move |event: KeyboardEvent| {
                            if event.key() == Key::Escape {
                                event.prevent_default();
                                diff_pin.set(None);
                            }
                        },
                        div { class: "mp-sheet-head",
                            div { class: "mp-head",
                                div {
                                    h2 { class: "mp-sheet-title",
                                        if pin.tool_name.is_empty() { "(unnamed tool)" } else { "{pin.tool_name}" }
                                    }
                                    if !pin.server_url.is_empty() {
                                        p { class: "muted", "{pin.server_url}" }
                                    }
                                }
                            }
                            button {
                                class: "icon-btn",
                                r#type: "button",
                                title: "Close",
                                "aria-label": "Close",
                                autofocus: true,
                                onclick: move |_| diff_pin.set(None),
                                Icon { name: "x", size: 16 }
                            }
                        }
                        div { class: "mp-sheet-body",
                            div { class: "mp-status-line",
                                StatusChip { tone, text: label }
                                span { class: "chip mono", "pinned {short_hash(&pin.schema_sha256)}" }
                                span { class: "chip mono", "seen {short_hash(&pin.last_schema_sha256)}" }
                            }
                            if !pin.pinned_at.is_empty() || !pin.last_seen_at.is_empty() {
                                p { class: "tiny muted",
                                    if !pin.pinned_at.is_empty() {
                                        "pinned {short_when(&pin.pinned_at)}"
                                    }
                                    if !pin.pinned_at.is_empty() && !pin.last_seen_at.is_empty() {
                                        " · "
                                    }
                                    if !pin.last_seen_at.is_empty() {
                                        "last seen {short_when(&pin.last_seen_at)}"
                                    }
                                }
                            }
                            div { class: "integrity-diff-grid",
                                div {
                                    h3 { class: "mp-section-title", "Pinned schema" }
                                    pre { class: "integrity-schema", "{pinned_body}" }
                                }
                                div {
                                    h3 { class: "mp-section-title", "Last seen schema" }
                                    pre { class: "integrity-schema", "{seen_body}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The plugin page in the shared detail sheet: loading, a failure with a
/// retry, or the page itself. Renders nothing while no plugin is open.
#[component]
pub fn PluginSheet(session: Signal<Session>) -> Element {
    let mut session = session;
    let (open, detail, error) = {
        let state = session.read();
        (
            state.marketplace_open.clone(),
            state.state.marketplace_detail.clone(),
            state.state.marketplace_error.clone(),
        )
    };
    let Some(slug) = open else {
        return rsx! {};
    };
    if let Some(detail) = detail {
        return rsx! {
            PluginPage { key: "{detail.plugin.slug}", session, detail }
        };
    }
    let Some(message) = error else {
        return rsx! {
            div { class: "mp-sheet-scrim", onclick: move |_| session.write().close_plugin() }
            aside {
                class: "mp-sheet",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "Loading plugin",
                tabindex: "0",
                onkeydown: move |event: KeyboardEvent| {
                    if event.key() == Key::Escape {
                        session.write().close_plugin();
                    }
                },
                div { class: "mp-sheet-head",
                    h2 { class: "mp-sheet-title", "Loading" }
                    button {
                        class: "icon-btn",
                        r#type: "button",
                        title: "Close",
                        "aria-label": "Close",
                        autofocus: true,
                        onclick: move |_| session.write().close_plugin(),
                        Icon { name: "x", size: 16 }
                    }
                }
                div { class: "mp-sheet-body",
                    div { class: "row", role: "status", "aria-busy": "true",
                        span { class: "spinner", "aria-hidden": "true" }
                        span { class: "muted", "Loading plugin details\u{2026}" }
                    }
                }
            }
        };
    };
    rsx! {
        div { class: "mp-sheet-scrim", onclick: move |_| session.write().close_plugin() }
        aside {
            class: "mp-sheet",
            role: "alertdialog",
            "aria-modal": "true",
            "aria-label": "Plugin could not be opened",
            tabindex: "0",
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape {
                    session.write().close_plugin();
                }
            },
            div { class: "mp-sheet-head",
                h2 { class: "mp-sheet-title", "Plugin" }
                button {
                    class: "icon-btn",
                    r#type: "button",
                    title: "Close",
                    "aria-label": "Close",
                    autofocus: true,
                    onclick: move |_| session.write().close_plugin(),
                    Icon { name: "x", size: 16 }
                }
            }
            div { class: "mp-sheet-body",
                div { class: "banner err", role: "alert",
                    span { class: "grow", "{message}" }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        onclick: move |_| session.write().open_plugin(slug.clone()),
                        "Retry"
                    }
                }
                button {
                    class: "btn sm",
                    r#type: "button",
                    onclick: move |_| session.write().close_plugin(),
                    "Close"
                }
            }
        }
    }
}
