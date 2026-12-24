//! The Composio card: the member's key, then the apps linked through it.

use rune::{El, Tx, col, row, text};
use rune_kit::{ButtonVariant, Kit, TextInput};
use serabot_desktop::ConnectorStatus;
use serabot_desktop::integrations::COMPOSIO_ID;
use serabot_desktop::theme::Tone;

use super::Confirm;
use super::parts::{self, chip, note, styled};
use crate::app::App;

pub fn composio_card(s: &App, k: &Kit) -> Vec<El> {
    s.session
        .state
        .connectors
        .iter()
        .find(|c| c.id == COMPOSIO_ID)
        .map(|c| composio(s, k, c))
        .unwrap_or_default()
}

pub(super) fn composio(s: &App, k: &Kit, c: &ConnectorStatus) -> Vec<El> {
    let st = &s.ui.integrations;
    let flow = &s.session.panel.composio;
    let connected = c.connected == Some(true);
    let mut intro = note(
        k,
        "Let your bots use hundreds of apps, like Gmail, Slack, and GitHub.",
    );
    if connected && !flow.loaded && !flow.loading && !flow.busy && flow.error.is_none() {
        intro = intro.on_mount(|a: &mut App, _: &mut Tx| a.session.panel.composio.load(""));
    }
    let mut out = vec![intro];
    if let Some(error) = &flow.error {
        out.push(parts::error(k, error));
    }
    if !connected {
        out.push(note(
            k,
            "Paste a project key (ak_) from platform.composio.dev, a user key (uak_), or a Connect key (ck_) from Composio Connect.",
        ));
        out.push(parts::secret(
            k,
            "composio-key",
            "Your Composio key",
            &st.composio_key,
            "",
            st.revealed.contains("composio-key"),
            |a| &mut a.ui.integrations.composio_key,
            |a| a.ui.integrations.toggle("composio-key"),
            |a, _| save_composio_key(a),
        ));
        if !st.composio_key.text.trim().is_empty() {
            out.push(note(
                k,
                serabot_desktop::composio_flow::key_hint(&st.composio_key.text),
            ));
        }
        out.push(note(
            k,
            "The key stays on the server and is never shown again. It lets your bots use only the apps you link here.",
        ));
        out.push(parts::actions(vec![
            styled(
                k,
                "composio-connect",
                if flow.busy {
                    "Connecting…"
                } else {
                    "Connect"
                },
                ButtonVariant::Submit,
                flow.busy,
                |a, _| save_composio_key(a),
            ),
            parts::ghost(k, "composio-help", "How to get one", |a, _| {
                a.session
                    .open_in_browser("https://platform.composio.dev/".to_owned());
            }),
        ]));
        return out;
    }
    let managed = c.key_kind.as_deref() == Some("consumer");
    if managed {
        out.push(note(
            k,
            "This key manages its apps in Composio Connect. Link and unlink apps there.",
        ));
        out.push(parts::actions(vec![parts::button(
            k,
            "composio-dashboard",
            "Open Composio Connect",
            |a, _| {
                a.session
                    .open_in_browser("https://dashboard.composio.dev/".to_owned());
            },
        )]));
    }
    if let Some(slug) = &flow.waiting {
        out.push(parts::warning(
            k,
            &format!("Finish signing in to {slug} in your browser. SeraBot checks automatically."),
        ));
        out.push(parts::actions(vec![
            parts::button(k, "composio-check", "Check now", |a, _| {
                let query = a.session.panel.composio.query.clone();
                a.session.panel.composio.load(&query);
            }),
            parts::ghost(k, "composio-cancel", "Cancel", |a, _| {
                a.session.panel.composio.cancel_wait();
            }),
        ]));
    }
    if let Some(slug) = &flow.timed_out {
        out.push(parts::warning(
            k,
            &format!("Sign-in for {slug} timed out after 5 minutes. You can try connecting again."),
        ));
        out.push(parts::actions(vec![parts::ghost(
            k,
            "composio-dismiss",
            "Dismiss",
            |a, _| a.session.panel.composio.dismiss_timeout(),
        )]));
    }
    let search = TextInput::new(&st.composio_search)
        .label("Search apps")
        .placeholder("Search apps")
        .width(None)
        .on_edit(|a: &mut App| &mut a.ui.integrations.composio_search)
        .on_submit(|a: &mut App, _: &mut Tx| {
            let query = a.ui.integrations.composio_search.text.clone();
            a.session.panel.composio.load(&query);
        })
        .build(k);
    out.push(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(col().grow(1.0).min_w(0.0).child(search))
            .child(parts::button(k, "composio-search", "Search", |a, _| {
                let query = a.ui.integrations.composio_search.text.clone();
                a.session.panel.composio.load(&query);
            })),
    );
    if flow.loading && flow.apps.is_empty() {
        out.push(note(k, "Loading apps…"));
    } else if flow.loaded && flow.apps.is_empty() {
        out.push(note(k, "No apps match."));
    }
    for app in flow.apps.iter().take(60) {
        let account = flow.accounts.iter().find(|a| a.toolkit == app.slug);
        let slug = app.slug.clone();
        let trailing = match account {
            _ if managed => chip(
                k,
                Tone::Muted,
                if account.is_some() {
                    "Available"
                } else {
                    "Not linked"
                },
            ),
            Some(account) if account.is_active() => {
                let ask = Confirm::ComposioUnlink(account.id.clone());
                row()
                    .gap(8.0)
                    .items_center()
                    .child(chip(k, Tone::Ok, "Connected"))
                    .child(parts::ghost(
                        k,
                        &format!("unlink-{slug}"),
                        "Disconnect",
                        move |a, _| a.ui.integrations.confirm = Some(ask.clone()),
                    ))
            }
            Some(_) => row()
                .gap(8.0)
                .items_center()
                .child(chip(k, Tone::Warn, "Incomplete"))
                .child(parts::button(
                    k,
                    &format!("link-{slug}"),
                    "Connect again",
                    {
                        let slug = slug.clone();
                        move |a, _| a.session.panel.composio_connect(&slug)
                    },
                )),
            None => parts::button(k, &format!("link-{slug}"), "Connect", {
                let slug = slug.clone();
                move |a, _| a.session.panel.composio_connect(&slug)
            }),
        };
        out.push(
            row()
                .key(format!("app-{}", app.slug))
                .w_full()
                .min_h(40.0)
                .gap(12.0)
                .items_center()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(app.name.clone())
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .truncate(),
                        )
                        .child(
                            text(app.description.clone())
                                .font(k.ty.ui_compact)
                                .color(k.c.text_muted)
                                .truncate(),
                        ),
                )
                .child(trailing),
        );
    }
    out.push(parts::actions(vec![
        parts::ghost(k, "composio-refresh", "Refresh", |a, _| {
            a.session.refresh_connectors();
            let query = a.ui.integrations.composio_search.text.clone();
            a.session.panel.composio.load(&query);
        }),
        styled(
            k,
            "composio-remove",
            "Remove my key",
            ButtonVariant::Danger,
            flow.busy,
            |a, _| a.ui.integrations.confirm = Some(Confirm::ComposioRemoveKey),
        ),
    ]));
    out
}

fn save_composio_key(app: &mut App) {
    let st = &mut app.ui.integrations;
    if st.composio_key.text.trim().is_empty() {
        return;
    }
    let key = zeroize::Zeroizing::new(st.composio_key.text.clone());
    parts::wipe(&mut st.composio_key);
    app.session.panel.composio_save_key(&key);
}
