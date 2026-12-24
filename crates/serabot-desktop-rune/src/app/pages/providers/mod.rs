//! AI providers: the providers this server offers (each with the member's own
//! accounts), bot routing with fallbacks, the default model and, for the
//! admin, the providers that can still be added.

mod accounts;
mod add;
mod cards;
mod routing;
mod scenes;
mod sheet;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use rune::{Cx, El, TextEdit, Tx, col, el, row};
use rune_kit::{ButtonVariant, Kit, Select, SelectOption, SelectState, Skeleton};
use serabot_desktop::ProviderStatus;
use serabot_desktop::provider_view;
use serabot_desktop::usage_insights::CanaryReport;
use serde_json::Value;

use crate::app::pages::integrations::parts::{self, wipe};
use crate::app::pages::integrations::remote;
use crate::app::{App, icons, widgets};

pub use self::scenes::SCENES;

#[derive(Default)]
pub struct State {
    search: TextEdit,
    selects: BTreeMap<String, SelectState>,
    /// The provider whose removal is waiting for a yes.
    pub confirm_remove: Option<String>,
    pub add: Option<add::Draft>,
    canary: BTreeMap<String, Canary>,
    /// Fields of the Add account sheet and the cards, wiped after use.
    pub label: TextEdit,
    pub key: TextEdit,
    pub key_revealed: bool,
    pub code: TextEdit,
    pub client_secret: TextEdit,
    pub relay: Option<Value>,
    pub relay_busy: bool,
    pub relay_error: Option<String>,
    pub usage_open: bool,
    pub inbox: remote::Inbox,
}

impl State {
    fn wipe_sheet(&mut self) {
        wipe(&mut self.key);
        wipe(&mut self.code);
        wipe(&mut self.label);
        self.key_revealed = false;
    }
}

pub enum Canary {
    Running,
    Done(Result<CanaryReport, String>),
}

pub fn inbox(app: &mut App) -> &mut remote::Inbox {
    &mut app.ui.providers.inbox
}

/// Whether the server holds the sign-in of an OAuth provider.
fn signed_in_on_server(provider: &ProviderStatus) -> bool {
    let role = if provider.kind == "muse-code" {
        "api_key"
    } else {
        "refresh_token"
    };
    provider
        .secrets
        .get(role)
        .is_some_and(|secret| secret.configured)
}

fn usable(provider: &ProviderStatus) -> bool {
    provider_view::provider_usable(provider, signed_in_on_server(provider))
}

fn human_model(model: &str) -> String {
    let base = model.strip_suffix("-latest").unwrap_or(model);
    base.split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn human_provider(provider: &str) -> String {
    if provider == "default" {
        "Default provider".into()
    } else {
        human_model(provider)
    }
}

/// A labelled select whose open state lives in [`State::selects`].
#[allow(clippy::too_many_arguments)]
fn pick(
    s: &App,
    k: &Kit,
    key: String,
    label: &str,
    options: Vec<(String, String)>,
    current: &str,
    disabled: bool,
    on_choose: impl Fn(&mut App, &mut Tx, &str) + 'static,
    layer: &mut Vec<El>,
) -> El {
    let closed = SelectState::default();
    let open = s.ui.providers.selects.get(&key).unwrap_or(&closed);
    let owned = key.clone();
    // `Select::on_choose` asks for a `Clone` handler; an `Arc` makes any closure cloneable.
    let on_choose = std::sync::Arc::new(on_choose);
    let select = Select::options(
        key.clone(),
        options
            .into_iter()
            .map(|(id, label)| SelectOption::new(id, label)),
    )
    .label(label.to_owned())
    .current(Some(current))
    .fill()
    .disabled(disabled)
    .open_state(
        open,
        access(move |a: &mut App| a.ui.providers.selects.entry(owned.clone()).or_default()),
    )
    .on_choose(move |a: &mut App, id: &str, tx: &mut Tx| on_choose(a, tx, id))
    .build(k, layer);
    el().key(format!("{key}-field"))
        .w_full()
        .child(parts::labelled(k, label, select))
}

fn access<F>(f: F) -> F
where
    F: for<'a> Fn(&'a mut App) -> &'a mut SelectState,
{
    f
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let _ = cx;
    let session = &s.session;
    let state = &session.state;
    let can_write = session.can_admin();
    let admin = session.is_admin();
    let mut blocks = Vec::new();

    if let Some(message) = &session.admin_error {
        blocks.push(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .role("alert")
                .child(el().grow(1.0).min_w(0.0).child(parts::error(k, message)))
                .child(parts::ghost(k, "admin-error-dismiss", "Dismiss", |a, _| {
                    a.session.admin_error = None;
                })),
        );
    }
    if let Some(done) = &session.admin_notice {
        blocks.push(parts::note(k, done).role("status"));
    }

    blocks.push(routing::default_model(s, k, layer));
    if let Some(section) = routing::bot_routing(s, k, layer) {
        blocks.push(section);
    }

    if !state.providers_loaded {
        match &session.section_load_error {
            Some(message) => blocks.push(widgets::failed(
                k,
                &format!("Could not load AI providers. {message}"),
                |a| a.session.retry_section_load(),
            )),
            None => blocks.push(
                col()
                    .w_full()
                    .gap(12.0)
                    .role("status")
                    .label("Loading AI providers")
                    .child(Skeleton::new().height(120.0).build(k))
                    .child(Skeleton::new().height(120.0).build(k)),
            ),
        }
    } else if state.providers.is_empty() {
        let detail = if admin {
            "Sign in with Claude, ChatGPT, Google Antigravity or GitHub Copilot below, or add an API key, so your bots can answer."
        } else {
            "Your admin has not added a provider yet. Ask them to add one, then sign in or add your key here."
        };
        blocks.push(widgets::empty(
            k,
            &icons::PROVIDERS,
            "No AI providers yet",
            detail,
            None,
        ));
    } else {
        let ready = state.providers.iter().filter(|p| usable(p)).count();
        blocks.push(
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .child(widgets::section_title(k, "Your providers"))
                .child(parts::note(
                    k,
                    &format!("{ready} of {} ready", state.providers.len()),
                )),
        );
        for index in provider_view::card_order(&state.providers, usable) {
            blocks.push(cards::card(s, k, &state.providers[index], layer));
        }
    }

    if admin && state.providers_loaded {
        blocks.extend(add::directory(s, k));
    }
    blocks.push(usage(s, k));

    let mut header = vec![parts::styled(
        k,
        "refresh-models",
        "Refresh models",
        ButtonVariant::Neutral,
        !can_write,
        |a, _| a.session.fetch_models(),
    )];
    if admin {
        header.push(parts::button(k, "add-custom", "Custom provider", |a, _| {
            a.session.provider = Default::default();
            a.session.admin_error = None;
            add::open(a);
        }));
    }

    overlays(s, k, layer);

    let page = widgets::page_with(
        k,
        "AI providers",
        "Connect the models your bots use. Sign in with a plan you already have, or add an API key. Every account is yours alone and stays encrypted.",
        Some(row().gap(8.0).items_center().children(header)),
        blocks,
    );
    col()
        .key("providers-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_mount(|a: &mut App, tx: &mut Tx| {
            if a.session.credentials.is_some() {
                cards::load_relay(a, tx);
            }
        })
        .child(page)
}

fn usage(s: &App, k: &Kit) -> El {
    let open = s.ui.providers.usage_open;
    let mut body = vec![
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                el().grow(1.0)
                    .child(widgets::section_title(k, "Recent token usage")),
            )
            .child(parts::button(
                k,
                "usage-load",
                "Load last 7 days",
                |a, _| {
                    a.ui.providers.usage_open = true;
                    a.session.load_usage(7);
                },
            )),
    ];
    match &s.session.state.usage {
        Some(report) => {
            let mut lines = vec![
                ("Calls".to_owned(), report.totals.calls.to_string()),
                (
                    "Prompt tokens".to_owned(),
                    report.totals.prompt_tokens.to_string(),
                ),
                (
                    "Completion tokens".to_owned(),
                    report.totals.completion_tokens.to_string(),
                ),
                (
                    "Total tokens".to_owned(),
                    report.totals.total_tokens.to_string(),
                ),
            ];
            lines.extend(report.per_day.iter().take(14).map(|bucket| {
                (
                    bucket
                        .day
                        .clone()
                        .unwrap_or_else(|| "Unknown day".to_owned()),
                    format!("{} tokens · {} calls", bucket.total_tokens, bucket.calls),
                )
            }));
            for (name, value) in lines {
                body.push(
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(el().w(180.0).child(parts::note(k, &name)))
                        .child(parts::body(k, &value)),
                );
            }
            if report.per_day.is_empty() {
                body.push(parts::note(k, "No calls in this window."));
            }
        }
        None if open => body.push(parts::note(k, "Loading the report.").role("status")),
        None => body.push(parts::note(
            k,
            "No usage report loaded yet. Load the last 7 days to see calls and tokens.",
        )),
    }
    widgets::panel(k, body)
}

fn overlays(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.ui.providers;
    if let Some(id) = &ui.confirm_remove {
        let title = s
            .session
            .state
            .providers
            .iter()
            .find(|p| &p.id == id)
            .map(|p| cards::title(p))
            .unwrap_or_else(|| id.clone());
        let target = id.clone();
        parts::confirm(
            k,
            layer,
            "provider-confirm",
            &format!("Remove {title} for everyone? Chats pinned to it pick another route."),
            "Remove",
            |a| a.ui.providers.confirm_remove = None,
            move |a, _| {
                a.ui.providers.confirm_remove = None;
                a.session.remove_provider(target.clone());
            },
        );
    } else if s.session.accounts_ui.sheet_provider.is_some() {
        sheet::account_sheet(s, k, layer);
    } else if ui.add.is_some() {
        add::sheet(s, k, layer);
    }
    accounts::confirms(s, k, layer);
}
