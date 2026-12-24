//! The custom tools studio: list, edit, test and delete `custom.<slug>` tools.

use rune::{El, TextEdit, col, row, text};
use rune_kit::{ButtonVariant, Kit};
use serde_json::{Value, json};

use serabot_desktop::{CustomToolRecord, CustomToolSaveBody};

use super::Confirm;
use super::ui::{self, Tone};
use crate::app::App;

const SCHEMA: &str = r#"{"type":"object","properties":{"input":{"type":"string"}}}"#;
const SCRIPT: &str = "def run(args, ctx):\n    return {\"echo\": args.get(\"input\", \"hello\")}\n";
const URL: &str = "https://api.example.invalid/v1/items?q={{input}}";
const HEADERS: &str = r#"{"Authorization": "Bearer {{vault:api_key}}"}"#;
const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

#[derive(Default)]
pub struct Forms {
    /// The editor is open; `Some(slug)` edits that tool.
    open: Option<Option<String>>,
    slug: TextEdit,
    name: TextEdit,
    http: bool,
    read_only: bool,
    enabled: bool,
    description: TextEdit,
    schema: TextEdit,
    script: TextEdit,
    packages: TextEdit,
    timeout: TextEdit,
    method: usize,
    url: TextEdit,
    headers: TextEdit,
    template: TextEdit,
    test_args: TextEdit,
}

pub fn load(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "custom",
        "Could not load your custom tools.",
        |api, _| api.list_custom_tools().map_err(|e| e.to_string()),
        |data, tools| data.custom_tools = Some(tools),
    );
}

fn forms(app: &mut App) -> &mut Forms {
    &mut app.ui.settings.tools.custom
}

fn new_tool(app: &mut App) {
    app.ui.settings.remote.lock().tool_test = None;
    *forms(app) = Forms {
        open: Some(None),
        enabled: true,
        schema: TextEdit::new(SCHEMA),
        script: TextEdit::new(SCRIPT),
        timeout: TextEdit::new("30"),
        url: TextEdit::new(URL),
        headers: TextEdit::new(HEADERS),
        test_args: TextEdit::new(r#"{"input":"sample"}"#),
        ..Forms::default()
    };
}

fn edit_tool(app: &mut App, tool: &CustomToolRecord) {
    new_tool(app);
    let form = forms(app);
    let text = |key: &str| tool.config[key].as_str().unwrap_or_default().to_owned();
    form.open = Some(Some(tool.slug.clone()));
    form.slug = TextEdit::new(tool.slug.clone());
    form.name = TextEdit::new(tool.name.clone());
    form.http = tool.kind == "http";
    form.read_only = tool.read_only;
    form.enabled = tool.enabled;
    form.description = TextEdit::new(tool.description.clone());
    form.schema = TextEdit::new(tool.parameters_schema.to_string());
    let timeout = tool.config["timeout_secs"]
        .as_u64()
        .unwrap_or(if form.http { 15 } else { 30 });
    form.timeout = TextEdit::new(timeout.to_string());
    if form.http {
        form.method = METHODS
            .iter()
            .position(|m| *m == text("method"))
            .unwrap_or(0);
        form.url = TextEdit::new(text("url_template"));
        form.headers = TextEdit::new(tool.config["headers"].to_string());
        form.template = TextEdit::new(text("body_template"));
    } else {
        form.script = TextEdit::new(text("script"));
        let packages: Vec<&str> = tool.config["packages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        form.packages = TextEdit::new(packages.join(", "));
    }
}

fn set_kind(app: &mut App, http: bool) {
    let form = forms(app);
    let default = if form.http { "15" } else { "30" };
    if form.timeout.text == default {
        form.timeout = TextEdit::new(if http { "15" } else { "30" });
    }
    form.http = http;
}

/// Checks the editor and builds what the server takes.
fn build_body(form: &Forms) -> Result<(String, CustomToolSaveBody), &'static str> {
    let slug = form.slug.text.trim().to_owned();
    let valid = (2..=40).contains(&slug.len())
        && slug.starts_with(|c: char| c.is_ascii_lowercase())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if !valid {
        return Err("The id is 2 to 40 characters: a letter first, then a-z, 0-9, _ or -.");
    }
    let name = form.name.text.trim().to_owned();
    if name.is_empty() {
        return Err("Give the tool a name.");
    }
    let schema: Value = serde_json::from_str(form.schema.text.trim())
        .map_err(|_| "The parameter schema must be valid JSON.")?;
    let timeout: u64 = form
        .timeout
        .text
        .trim()
        .parse()
        .map_err(|_| "Timeout must be a whole number of seconds.")?;
    let config = if form.http {
        let headers: std::collections::BTreeMap<String, String> = serde_json::from_str(
            form.headers.text.trim(),
        )
        .map_err(|_| "Headers must be JSON with text values, like {\"Accept\": \"*/*\"}.")?;
        json!({
            "method": METHODS[form.method.min(4)],
            "url_template": form.url.text.trim(),
            "headers": headers,
            "body_template": form.template.text,
            "timeout_secs": timeout,
        })
    } else {
        json!({
            "script": form.script.text,
            "packages": super::tools::package_names(&form.packages.text),
            "timeout_secs": timeout,
        })
    };
    Ok((
        slug,
        CustomToolSaveBody {
            name,
            description: form.description.text.trim().to_owned(),
            kind: if form.http { "http" } else { "python" }.into(),
            config,
            parameters_schema: schema,
            read_only: form.read_only,
            enabled: form.enabled,
        },
    ))
}

fn save(app: &mut App) {
    let (slug, body) = match build_body(forms(app)) {
        Ok(built) => built,
        Err(message) => {
            app.ui.settings.remote.lock().fail("custom", message);
            return;
        }
    };
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "custom",
        "Could not save the tool.",
        move |api, _| {
            api.save_custom_tool(&slug, &body)
                .map_err(|e| e.to_string())?;
            api.list_custom_tools().map_err(|e| e.to_string())
        },
        |data, tools| {
            data.custom_tools = Some(tools);
            data.wrote("custom", "Tool saved.");
        },
    );
}

pub fn delete_tool(app: &mut App, slug: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "custom",
        "Could not delete the tool.",
        move |api, _| {
            api.delete_custom_tool(&slug).map_err(|e| e.to_string())?;
            api.list_custom_tools().map_err(|e| e.to_string())
        },
        |data, tools| {
            data.custom_tools = Some(tools);
            data.wrote("custom", "Tool deleted.");
        },
    );
}

fn test(app: &mut App) {
    let form = forms(app);
    let slug = form.slug.text.trim().to_owned();
    let Ok(args) = serde_json::from_str::<Value>(form.test_args.text.trim()) else {
        app.ui
            .settings
            .remote
            .lock()
            .fail("custom", "Test arguments must be valid JSON.");
        return;
    };
    app.ui.settings.remote.lock().tool_test = None;
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "custom",
        "The test did not run.",
        move |api, _| {
            api.test_custom_tool(&slug, &args)
                .map_err(|e| e.to_string())
        },
        |data, reply| {
            let mut out = reply.content;
            if let Some(value) = reply.data {
                out.push_str(&format!("\n{value}"));
            }
            if let Some(file) = reply.filename {
                out.push_str(&format!("\nFile: {file}"));
            }
            data.tool_test = Some(out);
        },
    );
}

fn editor(app: &App, k: &Kit, busy: bool, result: Option<&str>) -> El {
    let form = &app.ui.settings.tools.custom;
    let editing = matches!(form.open, Some(Some(_)));
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(ui::divider(k))
        .child(ui::strong(
            k,
            if editing { "Edit tool" } else { "New tool" },
        ));
    body = if editing {
        body.child(ui::kv(k, "Tool id", form.slug.text.clone()))
    } else {
        body.child(ui::field(k, "Tool id", &form.slug, "lookup_item", |s| {
            &mut s.ui.settings.tools.custom.slug
        }))
    };
    body = body
        .child(ui::field(
            k,
            "Tool name",
            &form.name,
            "Look up an item",
            |s| &mut s.ui.settings.tools.custom.name,
        ))
        .child(ui::choices(
            k,
            "tool-kind",
            "Kind",
            &["Python", "HTTP request"],
            Some(usize::from(form.http)),
            |s: &mut App, i, _| set_kind(s, i == 1),
        ))
        .child(ui::toggle(
            k,
            "tool-read-only",
            "Read only",
            "Tools that change something ask for your approval.",
            form.read_only,
            |s| forms(s).read_only = !forms(s).read_only,
        ))
        .child(ui::toggle(
            k,
            "tool-enabled",
            "Enabled",
            "",
            form.enabled,
            |s| forms(s).enabled = !forms(s).enabled,
        ))
        .child(ui::field(
            k,
            "What the tool does",
            &form.description,
            "Bots read this to decide when to use it",
            |s| &mut s.ui.settings.tools.custom.description,
        ))
        .child(ui::area(
            k,
            "Parameters (JSON schema)",
            &form.schema,
            3,
            |s| &mut s.ui.settings.tools.custom.schema,
        ));
    body = if form.http {
        body.child(ui::choices(
            k,
            "tool-method",
            "Method",
            &METHODS,
            Some(form.method),
            |s: &mut App, i, _| forms(s).method = i,
        ))
        .child(ui::field(k, "URL", &form.url, URL, |s| {
            &mut s.ui.settings.tools.custom.url
        }))
        .child(ui::area(k, "Headers (JSON)", &form.headers, 3, |s| {
            &mut s.ui.settings.tools.custom.headers
        }))
        .child(ui::area(k, "Body template", &form.template, 3, |s| {
            &mut s.ui.settings.tools.custom.template
        }))
    } else {
        body.child(ui::area(k, "Python script", &form.script, 8, |s| {
            &mut s.ui.settings.tools.custom.script
        }))
        .child(ui::field(
            k,
            "Packages",
            &form.packages,
            "Optional, separated by commas",
            |s| &mut s.ui.settings.tools.custom.packages,
        ))
    };
    body = body
        .child(ui::field(
            k,
            "Timeout in seconds",
            &form.timeout,
            "30",
            |s| &mut s.ui.settings.tools.custom.timeout,
        ))
        .child(ui::actions(vec![
            ui::button(
                k,
                if editing { "Update Tool" } else { "Save Tool" },
                ButtonVariant::Neutral,
                !busy,
                save,
            ),
            ui::ghost(k, "Close editor", |s| forms(s).open = None),
        ]));
    if editing {
        body = body
            .child(ui::area(
                k,
                "Test arguments (JSON)",
                &form.test_args,
                2,
                |s| &mut s.ui.settings.tools.custom.test_args,
            ))
            .child(ui::actions(vec![ui::button(
                k,
                "Run Test",
                ButtonVariant::Neutral,
                !busy,
                test,
            )]));
        if let Some(result) = result {
            body = body.child(
                text(result.to_owned())
                    .font(k.ty.small.mono())
                    .color(k.c.text_base)
                    .wrap()
                    .w_full(),
            );
        }
    }
    body
}

pub fn card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let busy = data.is_busy("custom");
    let mut body = Vec::new();
    match data.notes.get("custom") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    // A saved or deleted tool closes its editor.
    let saved = data.saved_count("custom");
    if saved > 0 {
        body.push(ui::once(format!("custom-saved-{saved}"), |s, _| {
            forms(s).open = None
        }));
    }
    match &data.custom_tools {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::actions(vec![ui::neutral(k, "Load tools", load)])),
        Some(tools) if tools.is_empty() => body.push(ui::small(
            k,
            "No custom tools yet. Create one to give your bots a script or a web request.",
        )),
        Some(tools) => {
            for tool in tools {
                let edit = tool.clone();
                let delete = tool.slug.clone();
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
                                    .child(ui::strong(k, tool.name.clone()))
                                    .child(ui::small(
                                        k,
                                        format!("custom.{} \u{b7} {}", tool.slug, tool.kind),
                                    )),
                            )
                            .child(if tool.enabled {
                                ui::chip(k, Tone::Ok, "Enabled")
                            } else {
                                ui::chip(k, Tone::Muted, "Off")
                            })
                            .child(ui::row_button(
                                k,
                                format!("tool-edit-{}", tool.slug),
                                "Edit",
                                ButtonVariant::Neutral,
                                true,
                                move |s| edit_tool(s, &edit),
                            ))
                            .child(ui::row_button(
                                k,
                                format!("tool-delete-{}", tool.slug),
                                "Delete",
                                ButtonVariant::Ghost,
                                true,
                                move |s| {
                                    s.ui.settings.confirm =
                                        Some(Confirm::DeleteTool(delete.clone()))
                                },
                            )),
                    ),
                );
            }
        }
    }
    if app.ui.settings.tools.custom.open.is_some() {
        body.push(editor(app, k, busy, data.tool_test.as_deref()));
    }
    ui::card(
        k,
        "Custom tools",
        "Your own tools, available to your bots as custom.<id>.",
        vec![ui::neutral(k, "New tool", new_tool).key("tool-new")],
        body,
    )
}
