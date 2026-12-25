//! The blocks the usage page is built from. These mirror `settings/ui.rs`;
//! they stay local because a page never reaches into another page's modules.

use rune::{Color, El, Icon, TextEdit, Tx, col, el, row, text};
use rune_kit::{Field, Kit, SegmentedControl, TextInput};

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
}

/// A status in words with a mark: colour is never the only sign.
pub fn chip(k: &Kit, tone: Tone, label: impl Into<String>) -> El {
    let (glyph, color, fill): (&'static Icon, Color, Color) = match tone {
        Tone::Ok => (&icons::CHECK, k.c.success.fg, k.c.success.bg),
        Tone::Warn => (&icons::ALERT, k.c.warning.fg, k.c.warning.bg),
        Tone::Danger => (&icons::ALERT_CIRCLE, k.c.danger.fg, k.c.danger.bg),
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

/// 1234567 -> "1,234,567".
pub fn group_digits(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if value < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}
