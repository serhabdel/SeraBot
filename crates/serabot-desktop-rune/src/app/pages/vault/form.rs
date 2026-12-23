//! The add and edit dialog. The typed value lives in a masked field and is
//! moved into the request, never drawn, logged or prefilled.

use rune::{El, SecretInput, TextEdit, Tx, col, el, row, secret_input, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, SegmentedControl, TextInput};
use serabot_desktop::panel::VaultForm;
use serabot_desktop::{VaultKind, VaultSource};
use zeroize::{Zeroize, Zeroizing};

use crate::app::App;

pub struct Fields {
    pub name: TextEdit,
    pub reference: TextEdit,
    pub username: TextEdit,
    pub domain: TextEdit,
    pub note: TextEdit,
    pub secret: SecretInput,
    /// Closing with something typed asks first.
    pub discard: bool,
}

impl Default for Fields {
    fn default() -> Self {
        Self {
            name: TextEdit::default(),
            reference: TextEdit::default(),
            username: TextEdit::default(),
            domain: TextEdit::default(),
            note: TextEdit::default(),
            secret: SecretInput::empty().single_line(),
            discard: false,
        }
    }
}

impl Fields {
    fn of(form: &VaultForm) -> Self {
        Self {
            name: TextEdit::new(form.name.clone()),
            reference: TextEdit::new(form.reference.clone()),
            username: TextEdit::new(form.username.clone()),
            note: TextEdit::new(form.note.clone()),
            ..Self::default()
        }
    }

    fn wipe(&mut self) {
        self.secret.clear_and_hide();
        *self = Self::default();
    }
}

fn form(s: &mut App) -> Option<&mut VaultForm> {
    s.session.panel.vault.form.as_mut()
}

pub fn open_new(s: &mut App) {
    s.session.panel.open_add_form();
    s.ui.vault.form.wipe();
}

pub fn open_replace(s: &mut App, name: &str) {
    s.session.panel.open_replace_form(name);
    if let Some(form) = s.session.panel.vault.form.as_ref() {
        s.ui.vault.form = Fields::of(form);
    }
}

fn has_unsaved(s: &App) -> bool {
    let fields = &s.ui.vault.form;
    s.session.panel.vault.form.as_ref().is_some_and(|form| {
        !fields.secret.is_empty()
            || !form.domain_draft.is_empty()
            || !form.reference.is_empty() && !form.replacing
            || !form.replacing
                && (!form.name.is_empty()
                    || !form.username.is_empty()
                    || !form.domains.is_empty()
                    || !form.note.is_empty())
    })
}

fn close(s: &mut App) {
    s.session.panel.close_form();
    s.ui.vault.form.wipe();
}

fn ask_close(s: &mut App) {
    if has_unsaved(s) {
        s.ui.vault.form.discard = true;
    } else {
        close(s);
    }
}

fn save(s: &mut App) {
    let fields = &s.ui.vault.form;
    let value = fields
        .secret
        .expose_secret(|v| Zeroizing::new(v.to_owned()));
    let Some(form) = s.session.panel.vault.form.as_mut() else {
        return;
    };
    if form.saving {
        return;
    }
    if !form.replacing {
        form.name = fields.name.text.clone();
    }
    form.reference = fields.reference.text.clone();
    form.username = fields.username.text.clone();
    form.note = fields.note.text.clone();
    form.domain_draft = fields.domain.text.clone();
    form.value.zeroize();
    form.value = value;
    s.session.panel.save_vault_form();
    if let Some(form) = s.session.panel.vault.form.as_ref() {
        // Accepted: the request holds the value now. Refused: the field keeps
        // it so the person can fix the other mistake.
        s.ui.vault.form.domain = TextEdit::new(form.domain_draft.clone());
        if form.saving {
            s.ui.vault.form.secret.clear_and_hide();
        }
    }
}

fn commit_domain(s: &mut App) {
    let draft = s.ui.vault.form.domain.text.clone();
    let draft = draft.trim_end_matches([',', ' ']).to_owned();
    if let Some(form) = form(s) {
        form.domain_draft = draft;
        form.commit_domain();
        let left = form.domain_draft.clone();
        s.ui.vault.form.domain = TextEdit::new(left);
    }
}

fn label(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.small_medium)
        .color(k.c.text_base)
}

fn field(k: &Kit, name: &str, control: El, hint: Option<String>, error: bool) -> El {
    let mut block = col().w_full().gap(4.0).child(label(k, name)).child(control);
    if let Some(hint) = hint {
        block = block.child(
            text(hint)
                .font(k.ty.small)
                .color(if error {
                    k.c.danger.fg
                } else {
                    k.c.text_muted
                })
                .wrap(),
        );
    }
    block
}

pub fn dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some(form) = s.session.panel.vault.form.as_ref() else {
        return;
    };
    let fields = &s.ui.vault.form;
    let is_reference = form.source.is_reference();
    let mut body = col().w_full().gap(12.0);

    body = body.child(if form.replacing {
        field(
            k,
            "Name",
            text(form.name.clone())
                .font(k.ty.body_medium)
                .color(k.c.text_base),
            None,
            false,
        )
    } else {
        let hint = form.name_hint();
        field(
            k,
            "Name",
            TextInput::new(&fields.name)
                .label("Name")
                .placeholder("e.g. venue-portal")
                .on_edit(|s: &mut App| &mut s.ui.vault.form.name)
                .on_change(|s: &mut App, _| {
                    let name = s.ui.vault.form.name.text.clone();
                    if let Some(form) = self::form(s) {
                        form.name = name;
                        form.error = None;
                    }
                })
                .build(k)
                .w_full(),
            hint.map(str::to_owned),
            hint.is_some(),
        )
    });

    let sources: Vec<&str> = VaultSource::ALL.iter().map(|v| v.label()).collect();
    body = body.child(field(
        k,
        "Value comes from",
        row().child(
            SegmentedControl::new(
                &sources,
                VaultSource::ALL.iter().position(|v| *v == form.source),
            )
            .key("vault-source")
            .label("Value comes from")
            .fit()
            .on_pick(|s: &mut App, i, _| {
                let Some(source) = VaultSource::ALL.get(i).copied() else {
                    return;
                };
                if let Some(form) = self::form(s) {
                    form.source = source;
                    form.error = None;
                    if source.is_reference() && form.kind == VaultKind::Note {
                        form.kind = VaultKind::Password;
                    }
                }
            })
            .build(k),
        ),
        None,
        false,
    ));

    let kinds: Vec<VaultKind> = VaultKind::ALL
        .into_iter()
        .filter(|kind| !is_reference || *kind != VaultKind::Note)
        .collect();
    let names: Vec<&str> = kinds.iter().map(|kind| kind.label()).collect();
    let selected = kinds.iter().position(|kind| *kind == form.kind);
    body = body.child(field(
        k,
        "Type",
        row().child(
            SegmentedControl::new(&names, selected)
                .key("vault-type")
                .label("Type")
                .fit()
                .on_pick(move |s: &mut App, i, _| {
                    let kind = kinds.get(i).copied();
                    if let (Some(kind), Some(form)) = (kind, self::form(s)) {
                        form.kind = kind;
                        form.error = None;
                    }
                })
                .build(k),
        ),
        is_reference
            .then(|| "Notes can only be saved in this Vault, not as external references.".into()),
        false,
    ));

    if form.kind == VaultKind::Password {
        body = body.child(field(
            k,
            "Username",
            TextInput::new(&fields.username)
                .label("Username")
                .placeholder("you@example.com")
                .on_edit(|s: &mut App| &mut s.ui.vault.form.username)
                .on_change(|s: &mut App, _| {
                    let name = s.ui.vault.form.username.text.clone();
                    if let Some(form) = self::form(s) {
                        form.username = name;
                    }
                })
                .build(k)
                .w_full(),
            None,
            false,
        ));
    }

    if is_reference {
        body = body.child(field(
            k,
            "Item reference",
            TextInput::new(&fields.reference)
                .label("Item reference")
                .placeholder(if form.source == VaultSource::ProtonPass {
                    "pass://Vault/Item/password"
                } else {
                    "op://Vault/Item/password"
                })
                .on_edit(|s: &mut App| &mut s.ui.vault.form.reference)
                .on_change(|s: &mut App, _| {
                    let reference = s.ui.vault.form.reference.text.clone();
                    if let Some(form) = self::form(s) {
                        form.reference = reference;
                        form.error = None;
                    }
                })
                .build(k)
                .w_full(),
            Some(format!(
                "The password is read from {} each time a bot types it. Nothing is copied here.",
                form.source.label()
            )),
            false,
        ));
    } else {
        let name = match form.kind {
            VaultKind::Password => "Password",
            VaultKind::ApiKey => "API key",
            VaultKind::Note => "Note text",
        };
        body = body.child(field(
            k,
            name,
            secret_input(&fields.secret, k.ty.body)
                .key("vault-secret")
                .label(name)
                .w_full()
                .h(36.0)
                .px(10.0)
                .radius(k.radius.md)
                .border(1.0, k.c.border_weak)
                .color(k.c.text_base)
                .on_secret_edit(|s: &mut App| &mut s.ui.vault.form.secret),
            Some(if form.replacing {
                "Saved securely. You can't view it again, so enter the new one.".into()
            } else {
                "Saved securely. You can't view it again.".into()
            }),
            false,
        ));
    }

    let mut chips = row().w_full().flex_wrap().gap(6.0);
    for domain in &form.domains {
        let remove = domain.clone();
        chips = chips.child(
            Button::new(format!("{domain} ×"))
                .variant(ButtonVariant::Neutral)
                .help(format!("Remove {domain}"))
                .on_press(move |s: &mut App| {
                    if let Some(form) = self::form(s) {
                        form.remove_domain(&remove);
                    }
                })
                .build(k)
                .key(format!("domain-{domain}")),
        );
    }
    let websites = col()
        .w_full()
        .gap(6.0)
        .child(chips)
        .child(
            TextInput::new(&fields.domain)
                .label("Add a website")
                .placeholder("example.com, then Enter")
                .on_edit(|s: &mut App| &mut s.ui.vault.form.domain)
                .on_change(|s: &mut App, _| {
                    let draft = s.ui.vault.form.domain.text.clone();
                    if draft.ends_with([',', ' ']) {
                        commit_domain(s);
                    } else if let Some(form) = self::form(s) {
                        form.domain_draft = draft;
                    }
                })
                .on_submit(|s: &mut App, _: &mut Tx| commit_domain(s))
                .build(k)
                .w_full(),
        );
    body = body.child(field(
        k,
        "Websites",
        websites,
        Some(form.domain_error.clone().unwrap_or_else(|| {
            "Required: the sites this login may be typed into. example.com also covers its subdomains."
                .into()
        })),
        form.domain_error.is_some(),
    ));
    body = body.child(field(
        k,
        "Note (optional)",
        TextInput::new(&fields.note)
            .label("Note")
            .placeholder("What is this for?")
            .on_edit(|s: &mut App| &mut s.ui.vault.form.note)
            .on_change(|s: &mut App, _| {
                let note = s.ui.vault.form.note.text.clone();
                if let Some(form) = self::form(s) {
                    form.note = note;
                }
            })
            .build(k)
            .w_full(),
        None,
        false,
    ));

    let mut footer = col().w_full().gap(8.0);
    if let Some(error) = &form.error {
        footer = footer.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    }
    let buttons = if fields.discard {
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text("Discard this unsaved entry?")
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Keep editing")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.ui.vault.form.discard = false)
                    .build(k),
            )
            .child(
                Button::new("Discard")
                    .variant(ButtonVariant::Danger)
                    .on_press(close)
                    .build(k),
            )
    } else {
        row()
            .w_full()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(ask_close)
                    .build(k),
            )
            .child(
                Button::new(if form.saving { "Saving" } else { "Save" })
                    .variant(ButtonVariant::Submit)
                    .disabled(form.saving)
                    .on_press(save)
                    .build(k),
            )
    };
    footer = footer.child(buttons);

    Dialog::new(
        "vault-form",
        if form.replacing {
            "Edit saved credential"
        } else {
            "Add a password or key"
        },
    )
    .width(520.0)
    .open(true)
    .click_outside(false)
    .body_scrollable(true)
    .on_close(ask_close)
    .child(body)
    .footer(footer)
    .build(k, layer);
}
