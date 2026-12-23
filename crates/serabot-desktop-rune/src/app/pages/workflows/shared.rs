//! Small parts Home, Tasks and Workflows share.

use rune::{Color, El, Icon, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::{App, icons, widgets};

/// A section heading with its count and actions on the right.
pub fn head(k: &Kit, title: &str, count: Option<usize>, actions: Vec<El>) -> El {
    let mut heading = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(widgets::section_title(k, title));
    if let Some(count) = count {
        heading = heading.child(faint(k, count.to_string()));
    }
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(heading)
        .children(actions)
}

/// A titled block of rows.
pub fn section(k: &Kit, title: &str, count: Option<usize>, actions: Vec<El>, body: Vec<El>) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(head(k, title, count, actions))
        .children(body)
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

pub fn faint(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.small).color(k.c.text_faint)
}

/// An icon and a word: status never rests on colour alone.
pub fn status(k: &Kit, glyph: &'static Icon, label: impl Into<String>, color: Color) -> El {
    row()
        .items_center()
        .gap(4.0)
        .child(rune::icon(glyph, 14.0).color(color))
        .child(text(label.into()).font(k.ty.small_medium).color(color))
}

pub fn warn(k: &Kit, label: &str) -> El {
    status(k, &icons::ALERT, label.to_owned(), k.c.warning.fg)
}

/// A line that says something failed.
pub fn error_line(k: &Kit, message: &str) -> El {
    row()
        .w_full()
        .role("alert")
        .items_center()
        .gap(8.0)
        .child(rune::icon(&icons::ALERT_CIRCLE, 14.0).color(k.c.danger.fg))
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// A warning strip with one action.
pub fn notice(k: &Kit, message: &str, action: Option<El>) -> El {
    let mut bar = row()
        .w_full()
        .role("status")
        .items_center()
        .gap(12.0)
        .px(12.0)
        .py(8.0)
        .radius(k.radius.md)
        .fill(k.c.warning.bg)
        .child(rune::icon(&icons::ALERT, 16.0).color(k.c.warning.fg))
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(k.c.warning.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(action) = action {
        bar = bar.child(action);
    }
    bar
}

pub fn button(k: &Kit, label: &str, on: impl Fn(&mut App) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .on_press(on)
        .build(k)
}

pub fn ghost(k: &Kit, label: &str, on: impl Fn(&mut App) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .on_press(on)
        .build(k)
}

/// A full-width row that opens something.
pub fn press_row(
    k: &Kit,
    key: String,
    label: &str,
    on: impl Fn(&mut App) + 'static,
    children: Vec<El>,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .items_center()
        .gap(12.0)
        .px(8.0)
        .py(8.0)
        .radius(k.radius.md)
        .hover_fill(k.c.hover)
        .on_press(on)
        .children(children)
}

/// The footer of a dialog: actions on the right.
pub fn footer(actions: Vec<El>) -> El {
    row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .padding(16.0)
        .children(actions)
}

/// An invisible element whose first layout runs `on` with the app: the way a
/// page loads its data when it opens. A new `key` runs it again.
pub fn hook(key: String, on: impl Fn(&mut App) + 'static) -> El {
    el().key(key)
        .w(0.0)
        .h(0.0)
        .on_layout(move |s: &mut App, _| on(s))
}
