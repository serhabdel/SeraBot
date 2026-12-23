//! Password managers: the write-only access token, connection test, sync and
//! the import picker. An import saves references only, never values.

use rune::{El, SecretInput, SecretVisibility, TextEdit, col, el, row, secret_input, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, Dialog, Kit, Skeleton, TextInput,
};
use serabot_desktop::{PasswordManager, VaultSource};
use zeroize::Zeroizing;

use crate::app::{App, widgets};

fn status(manager: &PasswordManager) -> (&'static str, BadgeVariant) {
    if !manager.enabled {
        ("Off on this server", BadgeVariant::Subtle)
    } else if manager.configured && manager.cli_found {
        ("Connected", BadgeVariant::Success)
    } else if manager.configured {
        ("Token saved", BadgeVariant::Neutral)
    } else if manager.cli_found {
        ("CLI ready, no token", BadgeVariant::Neutral)
    } else {
        ("CLI not installed", BadgeVariant::Warning)
    }
}

fn token_name(id: &str) -> &'static str {
    match id {
        "onepassword" => "OP_SERVICE_ACCOUNT_TOKEN",
        "protonpass" => "PROTON_PASS_PERSONAL_ACCESS_TOKEN",
        _ => "Access token",
    }
}

fn source_of(id: &str) -> Option<VaultSource> {
    match id {
        "onepassword" => Some(VaultSource::OnePassword),
        "protonpass" => Some(VaultSource::ProtonPass),
        _ => None,
    }
}

pub fn section(s: &App, k: &Kit) -> El {
    let vault = &s.session.panel.vault;
    let mut block = col()
        .w_full()
        .gap(8.0)
        .child(widgets::section_title(k, "Password managers"))
        .child(widgets::muted(
            k,
            "Link a manager to reference logins without copying their values.",
        ));
    if let Some(error) = &vault.provider_error {
        block = block.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    }
    if let Some(source) = vault.import_loading {
        block = block.child(
            widgets::muted(k, &format!("Reading the logins from {}.", source.label()))
                .role("status"),
        );
    }
    if let Some(error) = &vault.import_error {
        block = block.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    }
    if !vault.providers_loaded {
        return block
            .child(widgets::muted(k, "Checking password managers."))
            .child(
                Skeleton::new()
                    .build(k)
                    .key("vault-managers-skeleton")
                    .h(72.0)
                    .w_full(),
            );
    }
    for manager in &vault.providers {
        block = block.child(card(s, k, manager));
    }
    block
}

fn card(s: &App, k: &Kit, manager: &PasswordManager) -> El {
    let vault = &s.session.panel.vault;
    let state = &s.ui.vault;
    let id = manager.id.clone();
    let (word, variant) = status(manager);
    let busy = vault.provider_busy.as_deref() == Some(id.as_str());
    let testing = vault.provider_testing.as_deref() == Some(id.as_str());
    let syncing = vault.provider_syncing.as_deref() == Some(id.as_str());
    let token = state.tokens.get(&id).unwrap_or(&state.blank);
    let typed = !token.is_empty();

    let head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(manager.name.clone())
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        )
        .child(Badge::new(word).variant(variant).build(k));
    let mut children = vec![head];
    if manager.enabled && !manager.cli_found {
        children.push(widgets::muted(
            k,
            "The server CLI installs automatically when you test the connection or use this manager.",
        ));
    }

    let for_edit = id.clone();
    let mut input = row().w_full().items_center().gap(8.0).child(
        secret_input(token, k.ty.body)
            .single_line()
            .key(format!("token-{id}"))
            .label(format!("{} access token", manager.name))
            .grow(1.0)
            .min_w(0.0)
            .h(36.0)
            .px(10.0)
            .radius(k.radius.md)
            .border(1.0, k.c.border_weak)
            .color(k.c.text_base)
            .on_secret_edit(move |s: &mut App| {
                s.ui.vault
                    .tokens
                    .entry(for_edit.clone())
                    .or_insert_with(|| SecretInput::empty().single_line())
            }),
    );
    if typed {
        let toggle = id.clone();
        input = input.child(
            Button::new(if token.is_revealed() { "Hide" } else { "Show" })
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut App| {
                    if let Some(token) = s.ui.vault.tokens.get_mut(&toggle) {
                        let next = if token.is_revealed() {
                            SecretVisibility::Hidden
                        } else {
                            SecretVisibility::Revealed
                        };
                        token.set_visibility(next);
                    }
                })
                .build(k)
                .key(format!("show-{id}")),
        );
    }
    let save = id.clone();
    input = input.child(
        Button::new(if busy { "Saving" } else { "Save token" })
            .variant(ButtonVariant::Neutral)
            .disabled(!typed || busy)
            .on_press(move |s: &mut App| {
                let Some(field) = s.ui.vault.tokens.get_mut(&save) else {
                    return;
                };
                if field.is_empty() || s.session.panel.vault.provider_busy.is_some() {
                    return;
                }
                let secret = field.expose_secret(|v| Zeroizing::new(v.to_owned()));
                field.clear_and_hide();
                s.session.panel.save_password_manager(save.clone(), secret);
            })
            .build(k)
            .key(format!("save-token-{id}")),
    );
    children.push(widgets::muted(
        k,
        &format!("{} (write-only)", token_name(&id)),
    ));
    children.push(input);

    let mut actions = row().w_full().flex_wrap().items_center().gap(8.0);
    let sync = manager.clone();
    actions = actions.child(
        Button::new(if syncing {
            "Syncing"
        } else {
            "Sync from server"
        })
        .variant(ButtonVariant::Neutral)
        .disabled(!manager.enabled || !manager.configured || syncing)
        .on_press(move |s: &mut App| s.session.panel.sync_provider(sync.clone()))
        .build(k)
        .key(format!("sync-{id}")),
    );
    let test = id.clone();
    actions = actions.child(
        Button::new(if testing {
            "Testing"
        } else {
            "Test connection"
        })
        .variant(ButtonVariant::Ghost)
        .disabled(testing)
        .on_press(move |s: &mut App| s.session.panel.test_password_manager(test.clone()))
        .build(k)
        .key(format!("test-{id}")),
    );
    if let Some(source) = source_of(&id) {
        actions = actions.child(
            Button::new("Import from this PC")
                .variant(ButtonVariant::Ghost)
                .disabled(vault.import_loading.is_some())
                .on_press(move |s: &mut App| {
                    s.ui.vault.import_search = TextEdit::default();
                    s.session.panel.start_import(source);
                })
                .build(k)
                .key(format!("import-{id}")),
        );
    }
    if manager.configured {
        if state.remove_token.as_deref() == Some(id.as_str()) {
            let remove = id.clone();
            actions = actions
                .child(
                    text(format!("Remove the saved {} token?", manager.name))
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(
                    Button::new("Remove token")
                        .variant(ButtonVariant::Danger)
                        .on_press(move |s: &mut App| {
                            s.ui.vault.remove_token = None;
                            s.session.panel.clear_password_manager(&remove);
                        })
                        .build(k)
                        .key(format!("confirm-remove-{id}")),
                )
                .child(
                    Button::new("Keep")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.ui.vault.remove_token = None)
                        .build(k)
                        .key(format!("keep-token-{id}")),
                );
        } else {
            let ask = id.clone();
            actions = actions.child(
                Button::new("Remove")
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut App| s.ui.vault.remove_token = Some(ask.clone()))
                    .build(k)
                    .key(format!("remove-{id}")),
            );
        }
    }
    children.push(actions);

    if let Some(probe) = vault.provider_tests.get(&id) {
        let (word, color) = if probe.ok {
            ("Connection verified", k.c.success.fg)
        } else {
            ("Connection check failed", k.c.danger.fg)
        };
        children.push(
            text(format!("{word}: {}", probe.message))
                .font(k.ty.ui)
                .color(color)
                .role("status")
                .wrap(),
        );
    }
    if let Some(source) = source_of(&id) {
        let format = if source == VaultSource::ProtonPass {
            "pass://Vault/Item/field"
        } else {
            "op://Vault/Item/field"
        };
        children.push(widgets::muted(k, &format!("Reference format: {format}")));
        if source == VaultSource::ProtonPass {
            children.push(widgets::muted(
                k,
                "In pass.proton.me, open Settings, Access tokens, New token. Turn on \"Use for AI agent\", grant Viewer access to your chosen vaults, and paste the full pst_...::... token above. Every autofill is logged in Proton Pass Agent Activity.",
            ));
        }
    }
    widgets::panel(k, children).key(format!("manager-{}", manager.id))
}

/// The logins a manager listed, to pick which become references.
pub fn import_dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some(picker) = &s.session.panel.vault.import else {
        return;
    };
    let query = s.ui.vault.import_search.text.clone();
    let shown: Vec<usize> = (0..picker.items.len())
        .filter(|&i| picker.items[i].matches_filter(&query))
        .collect();
    let count = picker.picked.iter().filter(|p| **p).count();
    let name = picker.source.label();

    let all = shown.clone();
    let none = shown.clone();
    let set = |indices: Vec<usize>, on: bool| {
        move |s: &mut App| {
            if let Some(picker) = s.session.panel.vault.import.as_mut() {
                for &i in &indices {
                    if let Some(picked) = picker.picked.get_mut(i) {
                        *picked = on;
                    }
                }
            }
        }
    };
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(widgets::muted(
            k,
            &format!(
                "Each login becomes a reference: the password stays in {name} and is read only when a bot types it."
            ),
        ))
        .child(
            TextInput::new(&s.ui.vault.import_search)
                .label("Filter logins")
                .placeholder("Filter logins")
                .on_edit(|s: &mut App| &mut s.ui.vault.import_search)
                .build(k)
                .w_full(),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Select all")
                        .variant(ButtonVariant::Ghost)
                        .on_press(set(all, true))
                        .build(k),
                )
                .child(
                    Button::new("Select none")
                        .variant(ButtonVariant::Ghost)
                        .on_press(set(none, false))
                        .build(k),
                ),
        );
    if picker.items.is_empty() {
        body = body.child(widgets::muted(k, "No logins were listed."));
    } else if shown.is_empty() {
        body = body.child(widgets::muted(k, &format!("No logins match \"{query}\".")));
    }
    for i in shown {
        let item = &picker.items[i];
        let mut about = item.vault.clone();
        if let Some(user) = &item.username {
            about = format!("{user} · {about}");
        }
        about = match &item.domain {
            Some(domain) => format!("{about} · {domain}"),
            None => format!("{about} · No site in this item. Add one after importing."),
        };
        body = body.child(
            Checkbox::new(picker.picked.get(i).copied().unwrap_or(false))
                .label(item.title.clone())
                .description(about)
                .wrap()
                .on_toggle(move |s: &mut App| s.session.panel.toggle_import_item(i))
                .build(k)
                .key(format!("import-item-{}", item.reference)),
        );
    }
    let mut footer = col().w_full().gap(8.0);
    if let Some(error) = &picker.error {
        footer = footer.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    }
    footer = footer.child(
        row()
            .w_full()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.session.panel.close_import())
                    .build(k),
            )
            .child(
                Button::new(if picker.saving {
                    "Importing".to_owned()
                } else {
                    format!("Import {count}")
                })
                .variant(ButtonVariant::Submit)
                .disabled(picker.saving || count == 0)
                .on_press(|s: &mut App| s.session.panel.import_picked())
                .build(k),
            ),
    );
    Dialog::new("vault-import", format!("Import from {name}"))
        .width(520.0)
        .open(true)
        .click_outside(false)
        .body_scrollable(true)
        .on_close(|s: &mut App| s.session.panel.close_import())
        .child(body)
        .footer(footer)
        .build(k, layer);
}
