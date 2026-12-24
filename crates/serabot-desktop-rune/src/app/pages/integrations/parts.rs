//! Small pieces the Integrations and Providers pages both draw.

use rune::{El, Icon, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Dialog, IconButton, IconButtonVariant,
    Kit, TextInput,
};
use serabot_desktop::theme::Tone;

use crate::app::{App, icons, widgets};

/// A status word with its colour. The word is always there.
pub fn chip(k: &Kit, tone: Tone, label: &str) -> El {
    let variant = match tone {
        Tone::Ok => BadgeVariant::Success,
        Tone::Warn => BadgeVariant::Warning,
        Tone::Danger => BadgeVariant::Danger,
        Tone::Muted => BadgeVariant::Neutral,
    };
    Badge::new(label.to_owned()).variant(variant).build(k)
}

pub fn note(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.ui_compact)
        .color(k.c.text_muted)
        .wrap()
}

pub fn body(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.ui)
        .color(k.c.text_base)
        .wrap()
}

pub fn error(k: &Kit, message: &str) -> El {
    text(message.to_owned())
        .font(k.ty.ui)
        .color(k.c.danger.fg)
        .wrap()
        .role("alert")
}

pub fn warning(k: &Kit, message: &str) -> El {
    Callout::warning().description(message.to_owned()).build(k)
}

/// A neutral button.
pub fn button(k: &Kit, key: &str, label: &str, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    styled(k, key, label, ButtonVariant::Neutral, false, on)
}

/// The one primary action of a view.
pub fn primary(k: &Kit, key: &str, label: &str, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    styled(k, key, label, ButtonVariant::Submit, false, on)
}

pub fn ghost(k: &Kit, key: &str, label: &str, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    styled(k, key, label, ButtonVariant::Ghost, false, on)
}

pub fn styled(
    k: &Kit,
    key: &str,
    label: &str,
    variant: ButtonVariant,
    disabled: bool,
    on: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let button = Button::new(label.to_owned())
        .variant(variant)
        .disabled(disabled)
        .on_press(move |app: &mut App, tx: &mut Tx| on(app, tx))
        .build(k);
    el().key(key.to_owned()).child(button)
}

pub fn icon_button(
    k: &Kit,
    key: &str,
    glyph: &'static Icon,
    label: &str,
    disabled: bool,
    on: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let button = IconButton::new(glyph)
        .label(label.to_owned())
        .variant(IconButtonVariant::Ghost)
        .disabled(disabled)
        .on_press(move |app: &mut App, tx: &mut Tx| on(app, tx))
        .build(k);
    el().key(key.to_owned()).child(button)
}

/// A row of buttons that wraps on a narrow window.
pub fn actions(children: Vec<El>) -> El {
    row()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .items_center()
        .children(children)
}

pub fn labelled(k: &Kit, label: &str, control: El) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(
            text(label.to_owned())
                .font(k.ty.ui_compact)
                .color(k.c.text_muted),
        )
        .child(control)
}

pub type Field = for<'a> fn(&'a mut App) -> &'a mut TextEdit;

pub fn input(
    k: &Kit,
    key: &str,
    label: &str,
    edit: &TextEdit,
    placeholder: &str,
    field: Field,
) -> El {
    let control = TextInput::new(edit)
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .width(None)
        .on_edit(field)
        .build(k);
    labelled(k, label, el().key(key.to_owned()).w_full().child(control))
}

/// A masked field with a Show button. The value is never drawn elsewhere.
#[allow(clippy::too_many_arguments)]
pub fn secret(
    k: &Kit,
    key: &str,
    label: &str,
    edit: &TextEdit,
    placeholder: &str,
    revealed: bool,
    field: Field,
    toggle: fn(&mut App),
    submit: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let (glyph, word) = if revealed {
        (&icons::EYE_OFF, "Hide")
    } else {
        (&icons::EYE, "Show")
    };
    let control = TextInput::new(edit)
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .width(None)
        .secure()
        .revealed(revealed)
        .on_edit(field)
        .on_submit(move |app: &mut App, tx: &mut Tx| submit(app, tx))
        .build(k);
    let line = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(el().key(key.to_owned()).grow(1.0).min_w(0.0).child(control))
        .child(icon_button(
            k,
            &format!("{key}-reveal"),
            glyph,
            &format!("{word} {label}"),
            false,
            move |app, _| toggle(app),
        ));
    labelled(k, label, line)
}

/// A centred dialog; Escape and the close button run `close`. The panel fits
/// its content up to the window (minus the layer margin) and the body scrolls
/// past that, so a long form never spills out of the window; actions that must
/// stay reachable belong in `footer`.
pub fn dialog(
    k: &Kit,
    layer: &mut Vec<El>,
    key: &str,
    title: &str,
    content: Vec<El>,
    footer: Option<El>,
    close: fn(&mut App),
) {
    let mut dialog = Dialog::new(key.to_owned(), title.to_owned())
        .open(true)
        .width(560.0)
        .fit()
        .body_scrollable(true)
        .child(col().w_full().gap(12.0).children(content))
        .on_close(move |app: &mut App| close(app));
    if let Some(footer) = footer {
        dialog = dialog.footer(footer);
    }
    dialog.build(k, layer);
}

/// Asks before something that cannot be taken back.
pub fn confirm(
    k: &Kit,
    layer: &mut Vec<El>,
    key: &str,
    question: &str,
    yes: &str,
    cancel: fn(&mut App),
    accept: impl Fn(&mut App, &mut Tx) + 'static,
) {
    let footer = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(ghost(k, "confirm-cancel", "Cancel", move |app, _| {
            cancel(app)
        }))
        .child(styled(
            k,
            "confirm-yes",
            yes,
            ButtonVariant::Danger,
            false,
            accept,
        ));
    Dialog::alert(key.to_owned(), "Are you sure?")
        .open(true)
        .width(440.0)
        .child(body(k, question))
        .footer(footer)
        .on_close(move |app: &mut App| cancel(app))
        .build(k, layer);
}

/// A full-width row that opens something: letter tile, name, one line, state.
pub fn open_row(
    k: &Kit,
    key: &str,
    name: &str,
    detail: &str,
    state: Option<(Tone, &str)>,
    on: impl Fn(&mut App) + 'static,
) -> El {
    let letter = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let mut line = row()
        .key(key.to_owned())
        .w_full()
        .min_h(52.0)
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .items_center()
        .radius(k.radius.md)
        .role("button")
        .label(name.to_owned())
        .focusable(true)
        .on_press(move |app: &mut App| on(app))
        .hover(k.c.hover)
        .focus_ring(2.0, 0.0, k.c.border_focus)
        .child(
            row()
                .size(32.0, 32.0)
                .center()
                .radius(k.radius.md)
                .fill(k.c.layer_02)
                .child(text(letter).font(k.ty.body_medium).color(k.c.text_base)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(name.to_owned())
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(detail.to_owned())
                        .font(k.ty.ui_compact)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        );
    if let Some((tone, label)) = state {
        line = line.child(chip(k, tone, label));
    }
    line.child(widgets::icon(k, &icons::CHEVRON_RIGHT, 16.0))
}

/// Clears a secret field, wiping what it held.
pub fn wipe(edit: &mut TextEdit) {
    use zeroize::Zeroize as _;
    edit.text.zeroize();
    *edit = TextEdit::new("");
}
