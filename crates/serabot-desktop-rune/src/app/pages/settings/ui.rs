//! The blocks every settings group is built from.

use rune::{Color, El, Icon, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Field, Kit, SegmentedControl, Skeleton, Switch, TextArea, TextInput,
};

use crate::app::{App, icons, theme, widgets};

pub type Lens = fn(&mut App) -> &mut TextEdit;

/// A titled panel. `aside` sits to the right of the title.
pub fn card(k: &Kit, title: &str, detail: &str, aside: Vec<El>, body: Vec<El>) -> El {
    let mut heading = col().gap(4.0).grow(1.0).min_w(0.0).child(
        text(title.to_owned())
            .font(theme::SECTION_TITLE)
            .color(k.c.text_base)
            .wrap()
            .role("heading"),
    );
    if !detail.is_empty() {
        heading = heading.child(widgets::muted(k, detail));
    }
    let mut head = row().w_full().items_start().gap(12.0).child(heading);
    if !aside.is_empty() {
        head = head.child(row().gap(8.0).items_center().children(aside));
    }
    let mut children = vec![head];
    children.extend(body);
    widgets::panel(k, children)
}

pub fn divider(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_weak)
}

pub fn small(k: &Kit, value: impl Into<String>) -> El {
    text(value.into())
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap()
}

pub fn body(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.ui).color(k.c.text_base).wrap()
}

pub fn strong(k: &Kit, value: impl Into<String>) -> El {
    text(value.into())
        .font(k.ty.ui_medium)
        .color(k.c.text_base)
        .wrap()
}

/// A label and its value on one line.
pub fn kv(k: &Kit, label: &str, value: impl Into<String>) -> El {
    row()
        .w_full()
        .gap(12.0)
        .items_start()
        .child(
            text(label.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(150.0),
        )
        .child(body(k, value).grow(1.0).min_w(0.0))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Danger,
    Muted,
}

/// A status in words with a mark: colour is never the only sign.
pub fn chip(k: &Kit, tone: Tone, label: impl Into<String>) -> El {
    let (glyph, color, fill): (&'static Icon, Color, Color) = match tone {
        Tone::Ok => (&icons::CHECK, k.c.success.fg, k.c.success.bg),
        Tone::Warn => (&icons::ALERT, k.c.warning.fg, k.c.warning.bg),
        Tone::Danger => (&icons::ALERT_CIRCLE, k.c.danger.fg, k.c.danger.bg),
        Tone::Muted => (&icons::DOTS, k.c.text_muted, k.c.layer_02),
    };
    row()
        .items_center()
        .gap(4.0)
        .px(8.0)
        .h(24.0)
        .radius(k.radius.md)
        .fill(fill)
        .child(rune::icon(glyph, 12.0).color(color))
        .child(text(label.into()).font(k.ty.small_medium).color(color))
}

/// A row with a switch: the label and its hint on the left.
pub fn toggle(
    k: &Kit,
    key: &str,
    label: &str,
    hint: &str,
    on: bool,
    press: impl Fn(&mut App) + 'static,
) -> El {
    let mut copy = col()
        .gap(2.0)
        .grow(1.0)
        .min_w(0.0)
        .child(strong(k, label.to_owned()));
    if !hint.is_empty() {
        copy = copy.child(small(k, hint.to_owned()));
    }
    row()
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(12.0)
        .child(copy)
        .child(
            Switch::new(on)
                .key(key.to_owned())
                .label(label.to_owned())
                .hide_label()
                .on_toggle(press)
                .build(k),
        )
}

/// A labelled row of mutually exclusive choices.
pub fn choices(
    k: &Kit,
    key: &str,
    label: &str,
    options: &[&str],
    selected: Option<usize>,
    pick: impl Fn(&mut App, usize, &mut Tx) + Clone + 'static,
) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(strong(k, label.to_owned()))
        .child(
            row().w_full().child(
                SegmentedControl::new(options, selected)
                    .key(key.to_owned())
                    .label(label.to_owned())
                    .on_pick(pick)
                    .build(k),
            ),
        )
}

pub fn field(k: &Kit, label: &str, edit: &TextEdit, placeholder: &str, lens: Lens) -> El {
    Field::new()
        .label(label.to_owned())
        .control(
            TextInput::new(edit)
                .label(label.to_owned())
                .placeholder(placeholder.to_owned())
                .width(None)
                .on_edit(lens)
                .build(k)
                .key(format!("input-{label}")),
        )
        .build(k)
}

pub fn area(k: &Kit, label: &str, edit: &TextEdit, rows: usize, lens: Lens) -> El {
    Field::new()
        .label(label.to_owned())
        .control(
            TextArea::new(edit)
                .label(label.to_owned())
                .width(None)
                .rows(rows)
                .return_inserts_newline(true)
                .on_edit(lens)
                .build(k)
                .key(format!("input-{label}")),
        )
        .build(k)
}

pub fn button(
    k: &Kit,
    label: &str,
    variant: ButtonVariant,
    enabled: bool,
    press: impl Fn(&mut App) + 'static,
) -> El {
    Button::new(label.to_owned())
        .variant(variant)
        .disabled(!enabled)
        .on_press(press)
        .build(k)
}

pub fn neutral(k: &Kit, label: &str, press: impl Fn(&mut App) + 'static) -> El {
    button(k, label, ButtonVariant::Neutral, true, press)
}

pub fn ghost(k: &Kit, label: &str, press: impl Fn(&mut App) + 'static) -> El {
    button(k, label, ButtonVariant::Ghost, true, press)
}

/// A button whose name says which row it belongs to.
pub fn row_button(
    k: &Kit,
    key: String,
    label: &str,
    variant: ButtonVariant,
    enabled: bool,
    press: impl Fn(&mut App) + 'static,
) -> El {
    button(k, label, variant, enabled, press).key(key)
}

/// Buttons side by side, wrapping when the pane is narrow.
pub fn actions(buttons: Vec<El>) -> El {
    row()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .items_center()
        .children(buttons)
}

/// Runs `on` once, the first time this key is on screen.
pub fn once(key: String, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    el().key(key).w(0.0).h(0.0).on_mount(on)
}

pub fn error(k: &Kit, message: &str) -> El {
    row()
        .w_full()
        .role("alert")
        .items_start()
        .gap(8.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.danger.bg)
        .child(rune::icon(&icons::ALERT_CIRCLE, 16.0).color(k.c.danger.fg))
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

pub fn notice(k: &Kit, message: &str) -> El {
    row()
        .w_full()
        .role("status")
        .items_start()
        .gap(8.0)
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.success.bg)
        .child(rune::icon(&icons::CHECK, 16.0).color(k.c.success.fg))
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(k.c.success.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Three waiting lines.
pub fn skeleton(k: &Kit) -> El {
    col()
        .w_full()
        .gap(8.0)
        .label("Loading")
        .child(Skeleton::new().build(k).w_full().h(16.0))
        .child(Skeleton::new().build(k).w(320.0).h(16.0))
        .child(Skeleton::new().build(k).w(220.0).h(16.0))
}

/// [`button`] whose handler also needs the window, for dialogs and the clipboard.
pub fn button_tx(
    k: &Kit,
    label: &str,
    variant: ButtonVariant,
    enabled: bool,
    press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    Button::new(label.to_owned())
        .variant(variant)
        .disabled(!enabled)
        .on_press(press)
        .build(k)
}
