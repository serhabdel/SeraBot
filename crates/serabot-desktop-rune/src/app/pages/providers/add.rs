//! For the admin: the providers that can still be added, and the sheet that
//! saves one.

use rune::{El, TextEdit, col, el, row};
use rune_kit::{ButtonVariant, Checkbox, Kit, TextInput};
use serabot_desktop::provider_presets::{self, ProviderPreset, provider_matches_preset};
use serabot_desktop::provider_view;

use super::pick;
use crate::app::pages::integrations::parts::{self, wipe};
use crate::app::{App, icons, widgets};

/// The provider kinds the server knows, as in the Dioxus app.
const KINDS: [&str; 28] = [
    "openai-compatible",
    "google-antigravity",
    "mistral",
    "deepseek",
    "minimax",
    "minimax-cn",
    "openai",
    "groq",
    "together",
    "fireworks",
    "openrouter",
    "xai",
    "cerebras",
    "moonshot",
    "gemini",
    "perplexity",
    "huggingface",
    "nebius",
    "sambanova",
    "muse-code",
    "anthropic",
    "opencode-go",
    "opencode-zen",
    "openai-codex",
    "github-copilot",
    "claude-agent-sdk",
    "kiro",
    "devin",
];

/// What the sheet is editing; copied into the session when saved.
#[derive(Default)]
pub struct Draft {
    pub id: TextEdit,
    pub base_url: TextEdit,
    pub models: TextEdit,
    pub secret_name: TextEdit,
    pub api_key: TextEdit,
    pub client_secret: TextEdit,
    pub preset: String,
    pub revealed: bool,
    pub advanced: bool,
    pub submitted: bool,
}

/// Opens the sheet on the session's provider draft.
pub fn open(app: &mut App) {
    let provider = &app.session.provider;
    let preset = provider_presets::presets()
        .iter()
        .find(|p| {
            !provider.kind.is_empty() && provider_matches_preset(&provider.id, &provider.kind, p)
        })
        .map(|p| p.id.to_owned())
        .unwrap_or_default();
    app.ui.providers.add = Some(Draft {
        id: TextEdit::new(&provider.id),
        base_url: TextEdit::new(&provider.base_url),
        models: TextEdit::new(&provider.models),
        secret_name: TextEdit::new(&provider.secret_name),
        api_key: TextEdit::new(""),
        client_secret: TextEdit::new(""),
        preset,
        ..Draft::default()
    });
}

fn close(app: &mut App) {
    if let Some(mut draft) = app.ui.providers.add.take() {
        wipe(&mut draft.api_key);
        wipe(&mut draft.client_secret);
    }
    wipe_session_secrets(app);
}

fn wipe_session_secrets(app: &mut App) {
    app.session.provider.api_key.clear();
    app.session.provider.oauth_client_secret.clear();
}

fn choose_preset(app: &mut App, id: &str) {
    let Some(preset) = provider_presets::preset_for(id).copied() else {
        if let Some(draft) = &mut app.ui.providers.add {
            draft.preset.clear();
        }
        return;
    };
    let provider = &mut app.session.provider;
    provider.id = preset.default_id.to_owned();
    provider.kind = preset.kind.to_owned();
    provider.base_url = preset.base_url.to_owned();
    provider.secret_name = preset.secret_name.to_owned();
    provider.models = preset.models.join(", ");
    provider.catalog_fetch = preset.catalog_fetch;
    provider.auth = preset.auth.to_owned();
    // The key belongs to one provider; a new preset starts without one.
    app.session.admin_error = None;
    close(app);
    open(app);
    if let Some(draft) = &mut app.ui.providers.add {
        draft.preset = preset.id.to_owned();
    }
}

fn save(app: &mut App) {
    if !app.session.can_admin() {
        return;
    }
    let existing: Vec<String> = app
        .session
        .state
        .providers
        .iter()
        .map(|p| p.id.clone())
        .collect();
    let Some(draft) = &mut app.ui.providers.add else {
        return;
    };
    draft.submitted = true;
    let refs: Vec<&str> = existing.iter().map(String::as_str).collect();
    let valid = provider_view::validate_provider_draft(
        &draft.id.text,
        &app.session.provider.kind,
        &draft.base_url.text,
        &draft.models.text,
        &draft.secret_name.text,
        &refs,
    )
    .is_valid();
    if !valid {
        draft.advanced = true;
        return;
    }
    let provider = &mut app.session.provider;
    provider.id = draft.id.text.clone();
    provider.base_url = draft.base_url.text.clone();
    provider.models = draft.models.text.clone();
    provider.secret_name = draft.secret_name.text.clone();
    provider.api_key = draft.api_key.text.clone();
    provider.oauth_client_secret = draft.client_secret.text.clone();
    app.session.save_provider();
    if app.session.admin_error.is_none() {
        close(app);
    } else {
        wipe_session_secrets(app);
    }
}

pub fn sheet(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some(draft) = &s.ui.providers.add else {
        return;
    };
    let session = &s.session;
    let existing: Vec<&str> = session
        .state
        .providers
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    let chosen = provider_presets::preset_for(&draft.preset).copied();
    let kind = session.provider.kind.clone();
    let check = provider_view::validate_provider_draft(
        &draft.id.text,
        &kind,
        &draft.base_url.text,
        &draft.models.text,
        &draft.secret_name.text,
        &existing,
    );
    // Errors appear once the field has something in it, or after a try.
    let shown = |edit: &TextEdit, error: Option<&'static str>| {
        error.filter(|_| draft.submitted || !edit.text.is_empty())
    };
    let mut body = Vec::new();
    if let Some(message) = &session.admin_error {
        body.push(parts::error(k, message));
    }
    let mut presets = vec![(String::new(), "Choose a preset".to_owned())];
    presets.extend(
        provider_presets::presets()
            .iter()
            .map(|p| (p.id.to_owned(), p.label.to_owned())),
    );
    body.push(pick(
        s,
        k,
        "preset".to_owned(),
        "Preset",
        presets,
        &draft.preset,
        false,
        |a, _, id| choose_preset(a, id),
        layer,
    ));
    if let Some(preset) = chosen {
        body.push(parts::note(
            k,
            &format!("{}. {}", preset.subtitle, preset.badge),
        ));
        if preset.auth == "oauth" {
            body.push(parts::note(
                k,
                if preset.sign_in == "device" {
                    "Sign-in only. Press Save and sign in: a code appears here to type on the provider's page. You can sign in with more than one account."
                } else {
                    "Sign-in only. Press Save and sign in: your browser opens the provider's sign-in page and the account appears here once you approve. You can sign in with more than one account."
                },
            ));
        } else if matches!(preset.sign_in, "pkce" | "browser") {
            body.push(parts::note(
                k,
                "Paste an API key below, or leave it empty and press Save and sign in to sign in with your browser.",
            ));
        } else if preset.auth == "none" {
            body.push(parts::note(
                k,
                "Local server. Needs no key or sign-in; change the address below if it runs on another machine.",
            ));
        }
        if !preset.risk.is_empty() {
            body.push(parts::warning(k, preset.risk));
        }
    }
    body.push(parts::input(
        k,
        "provider-id",
        "Provider id",
        &draft.id,
        "For example work",
        |a| &mut a.ui.providers.add.get_or_insert_default().id,
    ));
    if let Some(message) = shown(&draft.id, check.id_error) {
        body.push(parts::error(k, message));
    } else if check.duplicate_id_warning {
        body.push(parts::note(
            k,
            &format!(
                "Updates the existing \"{}\" provider.",
                draft.id.text.trim()
            ),
        ));
    }
    body.push(parts::input(
        k,
        "provider-url",
        "Base URL",
        &draft.base_url,
        "https://api.example.invalid/v1",
        |a| &mut a.ui.providers.add.get_or_insert_default().base_url,
    ));
    if let Some(message) = shown(&draft.base_url, check.base_url_error) {
        body.push(parts::error(k, message));
    }
    body.push(parts::input(
        k,
        "provider-models",
        "Models",
        &draft.models,
        "Model ids, comma separated",
        |a| &mut a.ui.providers.add.get_or_insert_default().models,
    ));
    match shown(&draft.models, check.models_error) {
        Some(message) => body.push(parts::error(k, message)),
        None => body.push(parts::note(k, "Comma-separated model ids, at least one.")),
    }
    if chosen.is_some_and(|p| p.auth == "oauth") {
        body.push(parts::note(
            k,
            "Each account's tokens are encrypted for you alone.",
        ));
    } else if chosen.is_none_or(|p| p.auth != "none") {
        body.push(parts::secret(
            k,
            "provider-key",
            "API key",
            &draft.api_key,
            "API key (leave empty if already stored)",
            draft.revealed,
            |a| &mut a.ui.providers.add.get_or_insert_default().api_key,
            |a| {
                if let Some(draft) = &mut a.ui.providers.add {
                    draft.revealed = !draft.revealed;
                }
            },
            |a, _| save(a),
        ));
        if let Some(url) = chosen.map(|p| p.key_url).filter(|url| !url.is_empty()) {
            body.push(parts::ghost(
                k,
                "provider-get-key",
                "Get a key",
                move |a, _| {
                    a.session.open_in_browser(url.to_owned());
                },
            ));
        }
    }
    body.push(
        Checkbox::new(draft.advanced)
            .label("Show advanced settings")
            .on_toggle(|a: &mut App| {
                if let Some(draft) = &mut a.ui.providers.add {
                    draft.advanced = !draft.advanced;
                }
            })
            .build(k),
    );
    if draft.advanced {
        let kinds = KINDS
            .iter()
            .map(|kind| ((*kind).to_owned(), (*kind).to_owned()))
            .collect();
        body.push(pick(
            s,
            k,
            "kind".to_owned(),
            "Kind",
            kinds,
            &kind,
            false,
            |a, _, id| a.session.provider.kind = id.to_owned(),
            layer,
        ));
        if chosen.is_some_and(|p| p.kind == "google-antigravity") {
            body.push(parts::secret(
                k,
                "provider-client-secret",
                "OAuth client secret (optional override)",
                &draft.client_secret,
                "Leave empty to use the built-in Google client",
                false,
                |a| &mut a.ui.providers.add.get_or_insert_default().client_secret,
                |_| {},
                |a, _| save(a),
            ));
            body.push(parts::note(
                k,
                "Sign-in works without this. Paste a secret only to replace the built-in Google client; it is stored encrypted on the server and never shown again.",
            ));
        }
        if chosen.is_none_or(|p| p.auth != "oauth") {
            body.push(parts::input(
                k,
                "provider-secret-name",
                "Secret name",
                &draft.secret_name,
                "For example WORK_API_KEY",
                |a| &mut a.ui.providers.add.get_or_insert_default().secret_name,
            ));
            if let Some(message) = shown(&draft.secret_name, check.secret_error) {
                body.push(parts::error(k, message));
            }
        }
    }
    body.push(
        Checkbox::new(session.provider.catalog_fetch)
            .label("Fetch the live model list (/models)")
            .on_toggle(|a: &mut App| {
                a.session.provider.catalog_fetch = !a.session.provider.catalog_fetch;
            })
            .build(k),
    );
    let signs_in = session.draft_signs_in(
        draft.id.text.trim(),
        kind.trim(),
        draft.api_key.text.trim().is_empty(),
    );
    let title = if existing.contains(&draft.id.text.trim()) {
        "Configure provider"
    } else {
        "Add provider"
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(parts::ghost(k, "provider-cancel", "Cancel", |a, _| {
            close(a)
        }))
        .child(parts::styled(
            k,
            "provider-save",
            if signs_in {
                "Save and sign in"
            } else {
                "Save provider"
            },
            ButtonVariant::Submit,
            !session.can_admin(),
            |a, _| save(a),
        ));
    parts::dialog(k, layer, "provider-sheet", title, body, Some(footer), close);
}

/// The "add a provider" blocks under the cards.
pub fn directory(s: &App, k: &Kit) -> Vec<El> {
    let query = s.ui.providers.search.text.clone();
    let (sign_in, keys) = provider_view::presets_to_add(&s.session.state.providers, &query);
    let mut out = vec![
        widgets::section_title(k, "Add a provider"),
        parts::note(
            k,
            "Members sign in or add their own keys once a provider is here.",
        ),
        el().key("preset-search").w_full().child(
            TextInput::new(&s.ui.providers.search)
                .label("Search providers to add")
                .placeholder("Search providers or models")
                .leading_icon(&icons::SEARCH)
                .clear_button()
                .width(None)
                .on_edit(|a: &mut App| &mut a.ui.providers.search)
                .build(k),
        ),
    ];
    if !sign_in.is_empty() {
        out.push(parts::body(k, "Sign in with an account"));
        for preset in &sign_in {
            out.push(plan_tile(s, k, preset));
        }
    }
    if !keys.is_empty() {
        out.push(parts::body(k, "Use an API key"));
        for preset in &keys {
            out.push(key_tile(k, preset));
        }
    }
    if !query.trim().is_empty() && sign_in.is_empty() && keys.is_empty() {
        out.push(parts::note(
            k,
            &format!("No provider matches \"{}\".", query.trim()),
        ));
        out.push(parts::button(k, "clear-search", "Clear search", |a, _| {
            a.ui.providers.search = TextEdit::new("");
        }));
    }
    out
}

fn tile(k: &Kit, name: &str, detail: &str, actions: Vec<El>) -> El {
    row()
        .w_full()
        .gap(12.0)
        .items_center()
        .min_h(48.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(parts::body(k, name))
                .child(parts::note(k, detail)),
        )
        .children(actions)
}

fn plan_tile(s: &App, k: &Kit, preset: &'static ProviderPreset) -> El {
    let existing = s
        .session
        .state
        .providers
        .iter()
        .find(|p| provider_matches_preset(&p.id, &p.kind, preset))
        .map(|p| p.id.clone());
    let takes_key = matches!(preset.auth, "api_key" | "oauth_or_key");
    let button = match preset.kind {
        "anthropic" | "claude-agent-sdk" => "Sign in with Claude",
        "openai-codex" => "Sign in with ChatGPT",
        "google-antigravity" => "Sign in with Google",
        "github-copilot" => "Sign in with GitHub",
        "mistral" => "Sign in with Mistral",
        _ => "Sign in",
    };
    let mut how = if preset.sign_in == "device" {
        "One-time code".to_owned()
    } else {
        "Browser sign-in".to_owned()
    };
    if takes_key {
        how.push_str(" or API key");
    }
    let mut detail = format!("{how}. {}", preset.note);
    if !preset.risk.is_empty() {
        detail.push_str(&format!(
            " Uses the vendor's own app sign-in: {}",
            preset.risk
        ));
    }
    let mut actions = vec![parts::styled(
        k,
        &format!("plan-{}", preset.id),
        button,
        ButtonVariant::Neutral,
        !s.session.can_admin(),
        move |a, _| {
            a.ui.providers.wipe_sheet();
            match &existing {
                // The sheet opens with the sign-in already started.
                Some(id) => a.session.sign_in_now(id),
                None => {
                    a.session.fill_provider_draft(preset, None);
                    // Saves the provider, then opens its sign-in at once.
                    a.session.save_provider();
                }
            }
        },
    )];
    if takes_key {
        actions.push(parts::ghost(
            k,
            &format!("plan-key-{}", preset.id),
            "Add a key",
            move |a, _| {
                a.session.fill_provider_draft(preset, None);
                open(a);
            },
        ));
    }
    tile(k, preset.label, &detail, actions)
}

fn key_tile(k: &Kit, preset: &'static ProviderPreset) -> El {
    let label = match preset.auth {
        "none" => "Set up",
        _ if preset.id == "custom" => "Configure",
        _ => "Add key",
    };
    let action = parts::ghost(k, &format!("key-{}", preset.id), label, move |a, _| {
        if preset.id == "custom" {
            a.session.provider = Default::default();
            a.session.admin_error = None;
        } else {
            a.session.fill_provider_draft(preset, None);
        }
        open(a);
    });
    tile(k, preset.label, preset.note, vec![action])
}
