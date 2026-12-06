//! Settings > Tools pane (v0.75.0): Managed Python Workspace, Custom Tools
//! Studio (`custom.<slug>`), and opt-in Desktop `rust-analyzer` LSP controls.

use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::ui::Icon;
use serabot_desktop::session::Session;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{
    ApiClient, CustomToolRecord, CustomToolSaveBody, CustomToolTestResponse, PythonWorkspaceStatus,
};

async fn call<T, F>(session: Signal<Session>, job: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(std::sync::Arc<Credentials>) -> Result<T, String> + Send + 'static,
{
    let creds = session.read().credentials.clone();
    let Some(creds) = creds else {
        return Err("Not signed in.".into());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    if let Err(err) = std::thread::Builder::new()
        .name("serabot-tools".into())
        .spawn(move || {
            let _ = tx.send(job(creds));
        })
    {
        return Err(format!("Could not start request thread: {err}"));
    }
    rx.await
        .map_err(|_| "Request thread exited unexpectedly.".to_owned())?
}

fn client(creds: &Credentials) -> Result<ApiClient, String> {
    ApiClient::new(creds.endpoint.clone(), creds.token.clone()).map_err(|e| e.to_string())
}

fn valid_slug_input(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (2..=40).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn parse_packages_input(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

#[component]
pub fn CustomToolsView(session: Signal<Session>) -> Element {
    let mut session = session;

    // Python workspace state
    let mut py_status = use_signal(|| Option::<PythonWorkspaceStatus>::None);
    let mut py_busy = use_signal(|| false);
    let mut py_error = use_signal(|| Option::<String>::None);
    let mut py_notice = use_signal(|| Option::<String>::None);
    let mut pkg_input = use_signal(String::new);

    // Custom tools list & editor state
    let mut tools = use_signal(Vec::<CustomToolRecord>::new);
    let mut tools_busy = use_signal(|| false);
    let mut tools_error = use_signal(|| Option::<String>::None);
    let mut tools_notice = use_signal(|| Option::<String>::None);
    let mut editing_slug = use_signal(|| Option::<String>::None);

    let mut form_slug = use_signal(String::new);
    let mut form_name = use_signal(String::new);
    let mut form_desc = use_signal(String::new);
    let mut form_kind = use_signal(|| "python".to_owned());
    let mut form_read_only = use_signal(|| true);
    let mut form_enabled = use_signal(|| true);
    let mut form_schema = use_signal(|| {
        "{\n  \"type\": \"object\",\n  \"properties\": {\n    \"input\": {\"type\": \"string\"}\n  }\n}"
            .to_owned()
    });
    let mut form_script = use_signal(|| {
        "def run(args, ctx):\n    return {\"echo\": args.get(\"input\", \"hello\")}\n".to_owned()
    });
    let mut form_py_packages = use_signal(String::new);
    let mut form_py_timeout = use_signal(|| "30".to_owned());
    let mut form_http_method = use_signal(|| "GET".to_owned());
    let mut form_http_url =
        use_signal(|| "https://api.example.invalid/v1/items?q={{input}}".to_owned());
    let mut form_http_headers =
        use_signal(|| "{\n  \"Authorization\": \"Bearer {{vault:api_key}}\"\n}".to_owned());
    let mut form_http_body = use_signal(String::new);
    let mut form_http_timeout = use_signal(|| "15".to_owned());

    // Live test runner state
    let mut test_args = use_signal(|| "{\"input\": \"sample\"}".to_owned());
    let mut test_busy = use_signal(|| false);
    let mut test_result = use_signal(|| Option::<CustomToolTestResponse>::None);

    // Local LSP preference state
    let (lsp_enabled, lsp_bin_path) = {
        let s = session.read();
        (
            s.prefs.lsp_enabled,
            s.prefs.rust_analyzer_path.clone().unwrap_or_default(),
        )
    };
    let mut lsp_path_draft = use_signal(|| lsp_bin_path.clone());

    let mut load_all = move || {
        py_busy.set(true);
        tools_busy.set(true);
        spawn(async move {
            let py_res = call(session, |c| {
                client(&c)?.python_status().map_err(|e| e.to_string())
            })
            .await;
            py_busy.set(false);
            match py_res {
                Ok(st) => {
                    py_status.set(Some(st));
                    py_error.set(None);
                }
                Err(e) => py_error.set(Some(e)),
            }
            let list_res = call(session, |c| {
                client(&c)?.list_custom_tools().map_err(|e| e.to_string())
            })
            .await;
            tools_busy.set(false);
            match list_res {
                Ok(list) => {
                    tools.set(list);
                    tools_error.set(None);
                }
                Err(e) => tools_error.set(Some(e)),
            }
        });
    };

    use_hook(load_all);

    let mut reset_form = move || {
        editing_slug.set(None);
        form_slug.set(String::new());
        form_name.set(String::new());
        form_desc.set(String::new());
        form_kind.set("python".into());
        form_read_only.set(true);
        form_enabled.set(true);
        form_schema.set(
            "{\n  \"type\": \"object\",\n  \"properties\": {\n    \"input\": {\"type\": \"string\"}\n  }\n}"
                .into(),
        );
        form_script.set(
            "def run(args, ctx):\n    return {\"echo\": args.get(\"input\", \"hello\")}\n".into(),
        );
        form_py_packages.set(String::new());
        form_py_timeout.set("30".into());
        form_http_method.set("GET".into());
        form_http_url.set("https://api.example.invalid/v1/items?q={{input}}".into());
        form_http_headers.set("{\n  \"Authorization\": \"Bearer {{vault:api_key}}\"\n}".into());
        form_http_body.set(String::new());
        form_http_timeout.set("15".into());
        test_result.set(None);
        tools_error.set(None);
        tools_notice.set(None);
    };

    let py_st = py_status.read().clone();
    let py_loading = *py_busy.read();
    let tool_list = tools.read().clone();
    let list_loading = *tools_busy.read();
    let cur_kind = form_kind.read().clone();
    let is_editing = editing_slug.read().clone();
    let is_test_busy = *test_busy.read();
    let cur_test_res = test_result.read().clone();

    rsx! {
        div { class: "stack",
            // Card 1: Managed Python Workspace
            div { class: "card",
                div { class: "settings-card-head",
                    div { class: "settings-card-head-copy",
                        h3 { class: "card-title", "Managed Python Workspace" }
                        p { class: "settings-card-desc",
                            "ReportLab, python-docx, openpyxl, pypdfium2, matplotlib and pinned binary wheels installed on the server for document building and custom tools."
                        }
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: py_loading,
                        onclick: move |_| load_all(),
                        Icon { name: "refresh", size: 13 }
                        "Refresh"
                    }
                }
                if let Some(err) = py_error.read().as_ref() {
                    div { class: "banner error", role: "alert", "{err}" }
                }
                if let Some(note) = py_notice.read().as_ref() {
                    div { class: "banner ok", role: "status", "{note}" }
                }
                if let Some(st) = py_st {
                    div { class: "settings-kv-list",
                        div { class: "kv-row",
                            span { class: "kv-key", "Status" }
                            span { class: "kv-val",
                                if !st.enabled {
                                    "Disabled in config"
                                } else if st.installing {
                                    "Installing workspace…"
                                } else if st.ready {
                                    "Ready"
                                } else {
                                    "Not initialized yet"
                                }
                            }
                        }
                        if let Some(ver) = st.python_version.as_ref() {
                            div { class: "kv-row",
                                span { class: "kv-key", "Python" }
                                span { class: "kv-val mono", "{ver}" }
                            }
                        }
                        if let Some(err) = st.error.as_ref() {
                            div { class: "kv-row",
                                span { class: "kv-key", "Last error" }
                                span { class: "kv-val error-text", "{err}" }
                            }
                        }
                        div { class: "kv-row",
                            span { class: "kv-key", "Default packages" }
                            span { class: "kv-val mono",
                                "{st.default_packages.join(\", \")}"
                            }
                        }
                        div { class: "kv-row",
                            span { class: "kv-key", "Extra packages" }
                            span { class: "kv-val mono",
                                if st.extra_packages.is_empty() {
                                    "(none)"
                                } else {
                                    "{st.extra_packages.join(\", \")}"
                                }
                            }
                        }
                    }
                    div { class: "row-actions",
                        button {
                            class: "btn sm",
                            r#type: "button",
                            disabled: py_loading || !st.enabled,
                            onclick: move |_| {
                                py_busy.set(true);
                                py_error.set(None);
                                py_notice.set(None);
                                spawn(async move {
                                    let res = call(session, |c| {
                                        client(&c)?.python_install(&[]).map_err(|e| e.to_string())
                                    })
                                    .await;
                                    py_busy.set(false);
                                    match res {
                                        Ok(resp) => {
                                            py_status.set(Some(resp.status));
                                            py_notice.set(Some("Managed Python workspace verified.".into()));
                                        }
                                        Err(e) => py_error.set(Some(e)),
                                    }
                                });
                            },
                            "Prepare / Repair Workspace"
                        }
                    }
                    if st.allow_dynamic_packages {
                        div { class: "field",
                            span { class: "field-label", "Install additional binary wheel packages" }
                            div { class: "row",
                                input {
                                    class: "input",
                                    r#type: "text",
                                    placeholder: "e.g. scipy>=1.14, beautifulsoup4",
                                    "aria-label": "Python packages to install",
                                    value: "{pkg_input}",
                                    oninput: move |e| pkg_input.set(e.value()),
                                }
                                button {
                                    class: "btn primary sm",
                                    r#type: "button",
                                    disabled: py_loading || pkg_input.read().trim().is_empty(),
                                    onclick: move |_| {
                                        let pkgs = parse_packages_input(&pkg_input.read());
                                        if pkgs.is_empty() {
                                            return;
                                        }
                                        py_busy.set(true);
                                        py_error.set(None);
                                        py_notice.set(None);
                                        spawn(async move {
                                            let res = call(session, move |c| {
                                                client(&c)?
                                                    .python_install(&pkgs)
                                                    .map_err(|e| e.to_string())
                                            })
                                            .await;
                                            py_busy.set(false);
                                            match res {
                                                Ok(resp) => {
                                                    let count = resp.installed.len();
                                                    py_status.set(Some(resp.status));
                                                    pkg_input.set(String::new());
                                                    py_notice.set(Some(format!(
                                                        "Installed {count} package(s) into managed workspace."
                                                    )));
                                                }
                                                Err(e) => py_error.set(Some(e)),
                                            }
                                        });
                                    },
                                    "Install"
                                }
                            }
                            span { class: "hint", "PEP 508 specs only; wheels only (--only-binary=:all:)." }
                        }
                    }
                } else if py_loading {
                    p { class: "hint", role: "status", "Loading Python workspace status…" }
                }
            }

            // Card 2: Custom Tools Studio
            div { class: "card",
                div { class: "settings-card-head",
                    div { class: "settings-card-head-copy",
                        h3 { class: "card-title", "Custom Tools Studio" }
                        p { class: "settings-card-desc",
                            "Create per-user tools exposed to your bots as custom.<slug> (isolated Python script or SSRF-pinned HTTPS webhook with {{vault:<name>}} headers)."
                        }
                    }
                    button {
                        class: "btn sm",
                        r#type: "button",
                        onclick: move |_| reset_form(),
                        Icon { name: "plus", size: 13 }
                        "New custom tool"
                    }
                }
                if let Some(err) = tools_error.read().as_ref() {
                    div { class: "banner error", role: "alert", "{err}" }
                }
                if let Some(note) = tools_notice.read().as_ref() {
                    div { class: "banner ok", role: "status", "{note}" }
                }
                if list_loading && tool_list.is_empty() {
                    p { class: "hint", role: "status", "Loading custom tools…" }
                } else if tool_list.is_empty() {
                    p { class: "hint", "No custom tools saved yet. Create one below or ask main to scaffold one with custom_tool_save." }
                } else {
                    div { class: "roster", role: "list",
                        for tool in tool_list.clone() {
                            {
                                let t_edit = tool.clone();
                                let slug_del = tool.slug.clone();
                                rsx! {
                                    div { key: "{tool.slug}", class: "roster-row", role: "listitem",
                                        div { class: "thread-copy",
                                            span { class: "thread-title",
                                                "{tool.name} "
                                                span { class: "chip muted mono", "custom.{tool.slug}" }
                                            }
                                            span { class: "thread-meta",
                                                "{tool.kind} · "
                                                if tool.read_only { "read-only" } else { "approval required" }
                                                " · "
                                                if tool.enabled { "enabled" } else { "disabled" }
                                            }
                                        }
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            onclick: move |_| {
                                                editing_slug.set(Some(t_edit.slug.clone()));
                                                form_slug.set(t_edit.slug.clone());
                                                form_name.set(t_edit.name.clone());
                                                form_desc.set(t_edit.description.clone());
                                                form_kind.set(t_edit.kind.clone());
                                                form_read_only.set(t_edit.read_only);
                                                form_enabled.set(t_edit.enabled);
                                                form_schema.set(
                                                    serde_json::to_string_pretty(&t_edit.parameters_schema)
                                                        .unwrap_or_else(|_| "{}".into()),
                                                );
                                                if t_edit.kind == "http" {
                                                    form_http_method.set(
                                                        t_edit.config["method"]
                                                            .as_str()
                                                            .unwrap_or("GET")
                                                            .to_owned(),
                                                    );
                                                    form_http_url.set(
                                                        t_edit.config["url_template"]
                                                            .as_str()
                                                            .unwrap_or("")
                                                            .to_owned(),
                                                    );
                                                    let hdrs = t_edit.config.get("headers").cloned().unwrap_or_else(|| json!({}));
                                                    form_http_headers.set(
                                                        serde_json::to_string_pretty(&hdrs)
                                                            .unwrap_or_else(|_| "{}".into()),
                                                    );
                                                    form_http_body.set(
                                                        t_edit.config["body_template"]
                                                            .as_str()
                                                            .unwrap_or("")
                                                            .to_owned(),
                                                    );
                                                    form_http_timeout.set(
                                                        t_edit.config["timeout_secs"]
                                                            .as_u64()
                                                            .unwrap_or(15)
                                                            .to_string(),
                                                    );
                                                } else {
                                                    form_script.set(
                                                        t_edit.config["script"]
                                                            .as_str()
                                                            .unwrap_or("")
                                                            .to_owned(),
                                                    );
                                                    let pkgs: Vec<String> = t_edit.config["packages"]
                                                        .as_array()
                                                        .map(|a| {
                                                            a.iter()
                                                                .filter_map(Value::as_str)
                                                                .map(ToOwned::to_owned)
                                                                .collect()
                                                        })
                                                        .unwrap_or_default();
                                                    form_py_packages.set(pkgs.join(", "));
                                                    form_py_timeout.set(
                                                        t_edit.config["timeout_secs"]
                                                            .as_u64()
                                                            .unwrap_or(30)
                                                            .to_string(),
                                                    );
                                                }
                                                test_result.set(None);
                                                tools_error.set(None);
                                                tools_notice.set(None);
                                            },
                                            "Edit"
                                        }
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            disabled: list_loading,
                                            title: "Delete custom tool",
                                            onclick: move |_| {
                                                let slug = slug_del.clone();
                                                tools_busy.set(true);
                                                tools_error.set(None);
                                                tools_notice.set(None);
                                                spawn(async move {
                                                    let slug_req = slug.clone();
                                                    let res = call(session, move |c| {
                                                        client(&c)?
                                                            .delete_custom_tool(&slug_req)
                                                            .map_err(|e| e.to_string())
                                                    })
                                                    .await;
                                                    match res {
                                                        Ok(()) => {
                                                            if editing_slug.read().as_deref() == Some(slug.as_str()) {
                                                                editing_slug.set(None);
                                                            }
                                                            if let Ok(list) = call(session, |c| {
                                                                client(&c)?.list_custom_tools().map_err(|e| e.to_string())
                                                            })
                                                            .await
                                                            {
                                                                tools.set(list);
                                                            }
                                                            tools_busy.set(false);
                                                            tools_notice.set(Some(format!("Deleted custom.{slug}.")));
                                                        }
                                                        Err(e) => {
                                                            tools_busy.set(false);
                                                            tools_error.set(Some(e));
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

                // Form
                div { class: "stack",
                    div { class: "wf-editor-grid",
                        label { class: "wf-field",
                            span { class: "wf-field-label", "Slug (custom.<slug>)" }
                            input {
                                class: "input mono",
                                r#type: "text",
                                disabled: is_editing.is_some(),
                                placeholder: "invoice_parser",
                                value: "{form_slug}",
                                oninput: move |e| form_slug.set(e.value()),
                            }
                            span { class: "wf-field-help", "2-40 lowercase [a-z0-9_-] chars starting with a letter." }
                        }
                        label { class: "wf-field",
                            span { class: "wf-field-label", "Display name" }
                            input {
                                class: "input",
                                r#type: "text",
                                placeholder: "Invoice Parser",
                                value: "{form_name}",
                                oninput: move |e| form_name.set(e.value()),
                            }
                        }
                        label { class: "wf-field",
                            span { class: "wf-field-label", "Kind" }
                            select {
                                class: "select",
                                value: "{cur_kind}",
                                onchange: move |e| form_kind.set(e.value()),
                                option { value: "python", selected: cur_kind == "python", "Python script (isolated workspace)" }
                                option { value: "http", selected: cur_kind == "http", "HTTPS webhook (SSRF-pinned)" }
                            }
                        }
                        div { class: "wf-field",
                            span { class: "wf-field-label", "Permissions" }
                            div { class: "row",
                                label { class: "wf-toggle",
                                    input {
                                        r#type: "checkbox",
                                        checked: *form_read_only.read(),
                                        onchange: move |e| form_read_only.set(e.checked()),
                                    }
                                    span { "Read-only (no side effects)" }
                                }
                                label { class: "wf-toggle",
                                    input {
                                        r#type: "checkbox",
                                        checked: *form_enabled.read(),
                                        onchange: move |e| form_enabled.set(e.checked()),
                                    }
                                    span { "Enabled" }
                                }
                            }
                        }
                    }
                    label { class: "wf-field",
                        span { class: "wf-field-label", "Description (shown to bots)" }
                        input {
                            class: "input",
                            r#type: "text",
                            placeholder: "What this tool does and when to call it",
                            value: "{form_desc}",
                            oninput: move |e| form_desc.set(e.value()),
                        }
                    }
                    label { class: "wf-field",
                        span { class: "wf-field-label", "JSON Parameters Schema" }
                        textarea {
                            class: "textarea mono",
                            rows: "4",
                            value: "{form_schema}",
                            oninput: move |e| form_schema.set(e.value()),
                        }
                    }

                    if cur_kind == "python" {
                        label { class: "wf-field",
                            span { class: "wf-field-label", "Python script (`def run(args, ctx):`)" }
                            textarea {
                                class: "textarea tall mono",
                                rows: "8",
                                value: "{form_script}",
                                oninput: move |e| form_script.set(e.value()),
                            }
                        }
                        div { class: "wf-editor-grid",
                            label { class: "wf-field",
                                span { class: "wf-field-label", "Required wheel packages (optional)" }
                                input {
                                    class: "input mono",
                                    r#type: "text",
                                    placeholder: "reportlab, openpyxl",
                                    value: "{form_py_packages}",
                                    oninput: move |e| form_py_packages.set(e.value()),
                                }
                            }
                            label { class: "wf-field",
                                span { class: "wf-field-label", "Timeout (seconds)" }
                                input {
                                    class: "input",
                                    r#type: "number",
                                    value: "{form_py_timeout}",
                                    oninput: move |e| form_py_timeout.set(e.value()),
                                }
                            }
                        }
                    } else {
                        div { class: "wf-editor-grid",
                            label { class: "wf-field",
                                span { class: "wf-field-label", "HTTP Method" }
                                select {
                                    class: "select",
                                    value: "{form_http_method}",
                                    onchange: move |e| form_http_method.set(e.value()),
                                    for m in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
                                        option { value: "{m}", selected: *form_http_method.read() == m, "{m}" }
                                    }
                                }
                            }
                            label { class: "wf-field",
                                span { class: "wf-field-label", "Timeout (seconds, 1-60)" }
                                input {
                                    class: "input",
                                    r#type: "number",
                                    value: "{form_http_timeout}",
                                    oninput: move |e| form_http_timeout.set(e.value()),
                                }
                            }
                        }
                        label { class: "wf-field",
                            span { class: "wf-field-label", "HTTPS URL Template" }
                            input {
                                class: "input mono",
                                r#type: "url",
                                placeholder: "https://api.example.invalid/items?q={{input}}",
                                value: "{form_http_url}",
                                oninput: move |e| form_http_url.set(e.value()),
                            }
                            span { class: "hint", "HTTPS only. Argument substitutions like {{arg}} are URL-encoded automatically. Secrets stay out of URLs." }
                        }
                        label { class: "wf-field",
                            span { class: "wf-field-label", "Headers JSON ({{vault:<name>}} allowed in header values)" }
                            textarea {
                                class: "textarea mono",
                                rows: "3",
                                value: "{form_http_headers}",
                                oninput: move |e| form_http_headers.set(e.value()),
                            }
                        }
                        label { class: "wf-field",
                            span { class: "wf-field-label", "Body Template (optional, POST/PUT/PATCH)" }
                            textarea {
                                class: "textarea mono",
                                rows: "3",
                                value: "{form_http_body}",
                                oninput: move |e| form_http_body.set(e.value()),
                            }
                        }
                    }

                    div { class: "row-actions",
                        button {
                            class: "btn primary sm",
                            r#type: "button",
                            disabled: list_loading,
                            onclick: move |_| {
                                let slug = form_slug.read().trim().to_owned();
                                if !valid_slug_input(&slug) {
                                    tools_error.set(Some("Slug must be 2-40 lowercase [a-z0-9_-] characters starting with a letter.".into()));
                                    return;
                                }
                                let schema: Value = match serde_json::from_str(&form_schema.read()) {
                                    Ok(v) => v,
                                    Err(e) => {
                                        tools_error.set(Some(format!("Invalid JSON parameters schema: {e}")));
                                        return;
                                    }
                                };
                                let kind_val = form_kind.read().clone();
                                let config = if kind_val == "http" {
                                    let hdrs: BTreeMap<String, String> =
                                        match serde_json::from_str(&form_http_headers.read()) {
                                            Ok(h) => h,
                                            Err(e) => {
                                                tools_error.set(Some(format!("Headers must be a JSON string object: {e}")));
                                                return;
                                            }
                                        };
                                    let body_tpl = form_http_body.read().trim().to_owned();
                                    let timeout_secs = form_http_timeout.read().trim().parse::<u64>().ok();
                                    json!({
                                        "method": form_http_method.read().clone(),
                                        "url_template": form_http_url.read().trim().to_owned(),
                                        "headers": hdrs,
                                        "body_template": (!body_tpl.is_empty()).then_some(body_tpl),
                                        "timeout_secs": timeout_secs,
                                    })
                                } else {
                                    let pkgs = parse_packages_input(&form_py_packages.read());
                                    let timeout_secs = form_py_timeout.read().trim().parse::<u64>().ok();
                                    json!({
                                        "script": form_script.read().clone(),
                                        "packages": pkgs,
                                        "timeout_secs": timeout_secs,
                                    })
                                };
                                let body = CustomToolSaveBody {
                                    name: form_name.read().trim().to_owned(),
                                    description: form_desc.read().trim().to_owned(),
                                    kind: kind_val,
                                    config,
                                    parameters_schema: schema,
                                    read_only: *form_read_only.read(),
                                    enabled: *form_enabled.read(),
                                };
                                tools_busy.set(true);
                                tools_error.set(None);
                                tools_notice.set(None);
                                spawn(async move {
                                    let slug_save = slug.clone();
                                    let res = call(session, move |c| {
                                        client(&c)?
                                            .save_custom_tool(&slug_save, &body)
                                            .map_err(|e| e.to_string())
                                    })
                                    .await;
                                    match res {
                                        Ok(saved) => {
                                            editing_slug.set(Some(saved.slug.clone()));
                                            if let Ok(list) = call(session, |c| {
                                                client(&c)?.list_custom_tools().map_err(|e| e.to_string())
                                            })
                                            .await
                                            {
                                                tools.set(list);
                                            }
                                            tools_busy.set(false);
                                            tools_notice.set(Some(format!("Saved custom.{}.", saved.slug)));
                                        }
                                        Err(e) => {
                                            tools_busy.set(false);
                                            tools_error.set(Some(e));
                                        }
                                    }
                                });
                            },
                            Icon { name: "check", size: 13 }
                            if is_editing.is_some() { "Update Tool" } else { "Save Tool" }
                        }
                    }

                    // Test runner
                    if let Some(active_slug) = is_editing.clone() {
                        div { class: "card",
                            h4 { class: "card-title", "Test Runner (custom.{active_slug})" }
                            label { class: "wf-field",
                                span { class: "wf-field-label", "Test Arguments JSON" }
                                textarea {
                                    class: "textarea mono",
                                    rows: "3",
                                    value: "{test_args}",
                                    oninput: move |e| test_args.set(e.value()),
                                }
                            }
                            div { class: "row-actions",
                                button {
                                    class: "btn sm",
                                    r#type: "button",
                                    disabled: is_test_busy,
                                    onclick: move |_| {
                                        let args: Value = match serde_json::from_str(&test_args.read()) {
                                            Ok(v) => v,
                                            Err(e) => {
                                                tools_error.set(Some(format!("Invalid test arguments JSON: {e}")));
                                                return;
                                            }
                                        };
                                        let slug_run = active_slug.clone();
                                        test_busy.set(true);
                                        tools_error.set(None);
                                        test_result.set(None);
                                        spawn(async move {
                                            let res = call(session, move |c| {
                                                client(&c)?
                                                    .test_custom_tool(&slug_run, &args)
                                                    .map_err(|e| e.to_string())
                                            })
                                            .await;
                                            test_busy.set(false);
                                            match res {
                                                Ok(out) => test_result.set(Some(out)),
                                                Err(e) => tools_error.set(Some(e)),
                                            }
                                        });
                                    },
                                    if is_test_busy { "Running…" } else { "Run Test" }
                                }
                            }
                            if let Some(res) = cur_test_res {
                                div { class: "stack",
                                    if !res.content.is_empty() {
                                        pre { class: "mono", "{res.content}" }
                                    }
                                    if let Some(data) = res.data.as_ref() {
                                        pre { class: "mono", "{serde_json::to_string_pretty(data).unwrap_or_default()}" }
                                    }
                                    if let Some(fname) = res.filename.as_ref() {
                                        span { class: "hint", "Generated artifact: {fname}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Card 3: Local Rust LSP opt-in
            div { class: "card",
                div { class: "settings-card-head",
                    div { class: "settings-card-head-copy",
                        h3 { class: "card-title", "Code Intelligence (Local Rust LSP)" }
                        p { class: "settings-card-desc",
                            "Opt-in local rust-analyzer integration for Projects. Never sends credentials or modifies files directly outside /v1/projects PUT."
                        }
                    }
                    Icon { name: "code", size: 16 }
                }
                label { class: "row",
                    input {
                        r#type: "checkbox",
                        checked: lsp_enabled,
                        onchange: move |e| {
                            let mut prefs = session.read().prefs.clone();
                            prefs.lsp_enabled = e.checked();
                            session.write().set_prefs(prefs);
                        },
                    }
                    span { class: "field-label", "Enable local rust-analyzer LSP in Projects workspace" }
                }
                label { class: "wf-field",
                    span { class: "wf-field-label", "Custom rust-analyzer executable path (optional; leave blank for PATH)" }
                    div { class: "row",
                        input {
                            class: "input mono",
                            r#type: "text",
                            placeholder: "rust-analyzer",
                            value: "{lsp_path_draft}",
                            oninput: move |e| lsp_path_draft.set(e.value()),
                        }
                        button {
                            class: "btn sm",
                            r#type: "button",
                            onclick: move |_| {
                                let mut prefs = session.read().prefs.clone();
                                let trimmed = lsp_path_draft.read().trim().to_owned();
                                prefs.rust_analyzer_path = (!trimmed.is_empty()).then_some(trimmed);
                                session.write().set_prefs(prefs);
                            },
                            "Save Path"
                        }
                    }
                }
            }
        }
    }
}
