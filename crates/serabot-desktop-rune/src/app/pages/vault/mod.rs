//! The member's passwords and keys. Values are write-only: the server never
//! sends one back, so nothing here can show or copy a saved value.

mod form;
mod managers;
mod scenes;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use rune::{Cx, El, SecretInput, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Kit, SegmentedControl, Skeleton, TextInput,
};
use serabot_desktop::panel::last_used_label;
use serabot_desktop::{VaultEntry, VaultKind, VaultSource};

use super::logs::wake_in;
use crate::app::{App, icons, widgets};

pub use scenes::SCENES;

#[derive(Default)]
pub struct State {
    pub search: TextEdit,
    pub site: TextEdit,
    /// `None` shows every kind.
    pub kind: Option<VaultKind>,
    pub form: form::Fields,
    /// What is being typed into each password manager's token field.
    pub tokens: BTreeMap<String, SecretInput>,
    blank: SecretInput,
    /// The password manager whose token removal is waiting for a yes.
    pub remove_token: Option<String>,
    pub import_search: TextEdit,
}

/// `(total, stored here, linked to a manager, site rules)`.
fn stats(entries: &[VaultEntry]) -> (usize, usize, usize, usize) {
    (
        entries.len(),
        entries
            .iter()
            .filter(|e| e.source == VaultSource::Local)
            .count(),
        entries.iter().filter(|e| e.source.is_reference()).count(),
        entries.iter().map(|e| e.domains.len()).sum(),
    )
}

/// The entries the search box and the kind filter let through.
fn filtered<'a>(
    entries: &'a [VaultEntry],
    query: &str,
    kind: Option<VaultKind>,
) -> Vec<&'a VaultEntry> {
    let query = query.trim().to_lowercase();
    entries
        .iter()
        .filter(|e| kind.is_none_or(|k| e.kind == k))
        .filter(|e| {
            query.is_empty()
                || [
                    Some(e.name.as_str()),
                    e.username.as_deref(),
                    e.reference.as_deref(),
                    Some(e.kind.label()),
                ]
                .into_iter()
                .flatten()
                .chain(e.domains.iter().map(String::as_str))
                .any(|field| field.to_lowercase().contains(&query))
        })
        .collect()
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let vault = &s.session.panel.vault;
    let waiting = vault.loading
        || !vault.loaded && vault.error.is_none()
        || vault.provider_busy.is_some()
        || vault.provider_testing.is_some()
        || vault.provider_syncing.is_some()
        || vault.import_loading.is_some()
        || vault.deleting.is_some();
    wake_in(cx, if waiting { 200 } else { 800 });

    let actions = (vault.form.is_none() && vault.loaded).then(|| {
        Button::new("Add credential")
            .icon(&icons::PLUS)
            .variant(ButtonVariant::Submit)
            .on_press(form::open_new)
            .build(k)
    });

    let mut blocks = Vec::new();
    if let Some(notice) = vault.notice.as_deref() {
        blocks.push(widgets::muted(k, notice).role("status"));
    }
    if vault.loaded {
        blocks.push(tiles(k, &vault.entries));
    }
    blocks.push(credentials(s, k));
    blocks.push(managers::section(s, k));
    if s.session.panel.has_auto_sync_candidate() {
        blocks.push(
            el().key("vault-auto-sync")
                .on_mount(|s: &mut App, _: &mut Tx| {
                    s.session.panel.maybe_auto_sync_providers();
                }),
        );
    }
    form::dialog(s, k, layer);
    managers::import_dialog(s, k, layer);

    widgets::page_with(
        k,
        "Security Vault",
        "Passwords and keys your bots can use. Values are write-only and never shown.",
        actions,
        blocks,
    )
}

fn tiles(k: &Kit, entries: &[VaultEntry]) -> El {
    let (total, local, linked, rules) = stats(entries);
    let tile = |label: &str, value: usize, hint: &str| {
        col()
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .gap(2.0)
            .padding(12.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .label(format!("{label}: {value}. {hint}"))
            .child(
                text(label.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            )
            .child(
                text(value.to_string())
                    .font(k.ty.body_medium)
                    .color(k.c.text_base),
            )
            .child(
                text(hint.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate(),
            )
    };
    row()
        .w_full()
        .items_stretch()
        .gap(8.0)
        .child(tile("Total credentials", total, "Across all sources"))
        .child(tile("Stored here", local, "Sealed on the server"))
        .child(tile("Manager linked", linked, "1Password and Proton Pass"))
        .child(tile("Site rules", rules, "Hosts a login may be used on"))
}

fn apply_site(s: &mut App) {
    let site = s.ui.vault.site.text.clone();
    s.session.panel.set_vault_domain_filter(site);
    s.session.panel.apply_vault_domain_filter();
}

fn reset_filters(s: &mut App) {
    s.ui.vault.search = TextEdit::default();
    s.ui.vault.kind = None;
    if !s.ui.vault.site.text.is_empty() || !s.session.panel.vault.domain_filter.is_empty() {
        s.ui.vault.site = TextEdit::default();
        apply_site(s);
    }
}

fn credentials(s: &App, k: &Kit) -> El {
    let vault = &s.session.panel.vault;
    let state = &s.ui.vault;
    let shown = filtered(&vault.entries, &state.search.text, state.kind);
    let mut head = row().w_full().items_center().gap(12.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(widgets::section_title(k, "Credentials"))
            .child(widgets::muted(
                k,
                "Names and sites only. Values are never shown.",
            )),
    );
    if vault.loaded {
        head = head.child(
            text(format!("{} of {}", shown.len(), vault.entries.len()))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    let mut block = col().w_full().gap(8.0).child(head);

    for pending in &vault.pending_secrets {
        let sites = if pending.domains.is_empty() {
            "Any domain".to_owned()
        } else {
            pending.domains.join(", ")
        };
        block = block.child(
            row()
                .key(format!("pending-{}", pending.card_id))
                .w_full()
                .items_center()
                .gap(8.0)
                .padding(12.0)
                .radius(k.radius.md)
                .fill(k.c.warning.bg)
                .child(
                    text(format!(
                        "Waiting in chat: {} ({}, {sites}). Finish the card in chat.",
                        pending.name,
                        pending.kind.label()
                    ))
                    .font(k.ty.ui)
                    .color(k.c.warning.fg)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                ),
        );
    }

    if let Some(error) = vault.error.as_deref() {
        block = block.child(widgets::failed(
            k,
            &format!("Could not load your vault. Nothing was changed. {error}"),
            |s| s.session.panel.ask_vault_list(),
        ));
        if !vault.loaded {
            return block;
        }
    }
    if !vault.loaded {
        return block.children((0..3).map(|i| {
            Skeleton::new()
                .build(k)
                .key(format!("vault-skeleton-{i}"))
                .h(56.0)
                .w_full()
        }));
    }

    block = block.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                TextInput::new(&state.search)
                    .label("Search credentials")
                    .placeholder("Search name, user or site")
                    .on_edit(|s: &mut App| &mut s.ui.vault.search)
                    .build(k)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                TextInput::new(&state.site)
                    .label("Server site filter")
                    .placeholder("Server site filter (example.com)")
                    .on_edit(|s: &mut App| &mut s.ui.vault.site)
                    .on_change(|s: &mut App, _| {
                        let site = s.ui.vault.site.text.clone();
                        s.session.panel.set_vault_domain_filter(site);
                    })
                    .on_submit(|s: &mut App, _| apply_site(s))
                    .build(k)
                    .w(240.0),
            )
            .child(
                Button::new("Apply")
                    .variant(ButtonVariant::Neutral)
                    .on_press(apply_site)
                    .build(k),
            ),
    );

    let count = |kind| vault.entries.iter().filter(|e| e.kind == kind).count();
    let mut labels = vec![format!("All ({})", vault.entries.len())];
    labels.extend(
        VaultKind::ALL
            .iter()
            .map(|kind| format!("{} ({})", kind.label(), count(*kind))),
    );
    let selected = state.kind.map_or(0, |kind| {
        VaultKind::ALL
            .iter()
            .position(|k| *k == kind)
            .map_or(0, |i| i + 1)
    });
    block = block.child(
        row().w_full().child(
            SegmentedControl::new(&labels, Some(selected))
                .key("vault-kind")
                .label("Kind of credential")
                .fit()
                .on_pick(|s: &mut App, i, _| {
                    s.ui.vault.kind = i
                        .checked_sub(1)
                        .and_then(|i| VaultKind::ALL.get(i))
                        .copied();
                })
                .build(k),
        ),
    );

    if vault.entries.is_empty() {
        return block.child(widgets::empty(
            k,
            &icons::LOCK,
            "Nothing saved yet",
            "Add a login or an API key. Your bots can use it to sign in for you, but never see the actual value.",
            None,
        ));
    }
    if shown.is_empty() {
        return block.child(widgets::empty(
            k,
            &icons::SEARCH,
            "No entries match your filter",
            "Try clearing your search or site filter.",
            Some(
                Button::new("Reset filters")
                    .variant(ButtonVariant::Neutral)
                    .on_press(reset_filters)
                    .build(k),
            ),
        ));
    }
    let mut list = col().w_full().role("list");
    for entry in shown {
        list = list.child(entry_row(s, k, entry));
    }
    block.child(list)
}

fn entry_row(s: &App, k: &Kit, entry: &VaultEntry) -> El {
    let vault = &s.session.panel.vault;
    let name = entry.name.clone();
    let confirming = vault.confirm_delete.as_deref() == Some(name.as_str());
    let deleting = vault.deleting.as_deref() == Some(name.as_str());

    let title = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(
            text(name.clone())
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(
            Badge::new(entry.kind.label())
                .variant(BadgeVariant::Neutral)
                .build(k),
        )
        .child(
            Badge::new(entry.source.label())
                .variant(BadgeVariant::Subtle)
                .build(k),
        );

    let mut facts = Vec::new();
    if let Some(user) = &entry.username {
        facts.push(user.clone());
    }
    facts.push(if entry.domains.is_empty() {
        "Any domain (no site limit)".into()
    } else {
        entry.domains.join(", ")
    });
    facts.push(last_used_label(entry.last_used_at.as_deref()));
    let mut about = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(title)
        .child(widgets::muted(k, &facts.join(" · ")));
    about = match &entry.reference {
        Some(reference) => {
            let copy = reference.clone();
            about.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(reference.clone())
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .truncate()
                            .min_w(0.0),
                    )
                    .child(
                        Button::new("Copy path")
                            .variant(ButtonVariant::Ghost)
                            .on_press(move |_: &mut App, tx: &mut Tx| tx.copy(copy.clone()))
                            .build(k)
                            .key(format!("copy-{name}")),
                    ),
            )
        }
        None => about.child(
            text("••••••••")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .label("Saved value, hidden"),
        ),
    };

    let actions = if confirming {
        row()
            .items_center()
            .gap(8.0)
            .child(text("Delete?").font(k.ty.small_medium).color(k.c.text_base))
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Danger)
                    .on_press(|s: &mut App| s.session.panel.confirm_delete())
                    .build(k)
                    .key(format!("confirm-{name}")),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.session.panel.cancel_delete())
                    .build(k)
                    .key(format!("keep-{name}")),
            )
    } else {
        let edit = name.clone();
        let ask = name.clone();
        row()
            .gap(4.0)
            .child(
                Button::new("Edit")
                    .variant(ButtonVariant::Ghost)
                    .disabled(deleting)
                    .on_press(move |s: &mut App| form::open_replace(s, &edit))
                    .build(k)
                    .key(format!("edit-{name}")),
            )
            .child(
                Button::new(if deleting { "Deleting" } else { "Delete" })
                    .variant(ButtonVariant::Ghost)
                    .disabled(deleting)
                    .on_press(move |s: &mut App| s.session.panel.ask_delete(&ask))
                    .build(k)
                    .key(format!("delete-{name}")),
            )
    };

    col()
        .key(format!("entry-{}", entry.name))
        .w_full()
        .role("listitem")
        .child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .py(10.0)
                .child(about)
                .child(actions),
        )
}
