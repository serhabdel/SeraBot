//! Small building blocks every page shares. Add here only what two pages need.

use rune::{El, Icon, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use super::{App, theme};

/// A scrolling page: title, one-line description, then its blocks.
pub fn page(k: &Kit, title: &str, description: &str, blocks: Vec<El>) -> El {
    page_with(k, title, description, None, blocks)
}

/// [`page`] with actions on the right of the title.
pub fn page_with(
    k: &Kit,
    title: &str,
    description: &str,
    actions: Option<El>,
    blocks: Vec<El>,
) -> El {
    let mut heading = col().gap(4.0).grow(1.0).min_w(0.0).child(
        text(title.to_owned())
            .font(theme::PAGE_TITLE)
            .color(k.c.text_base)
            .role("heading"),
    );
    if !description.is_empty() {
        heading = heading.child(muted(k, description));
    }
    let mut head = row().w_full().items_center().gap(16.0).child(heading);
    if let Some(actions) = actions {
        head = head.child(actions);
    }
    let mut body = col()
        .w_full()
        .max_w(1080.0)
        .gap(20.0)
        .padding(28.0)
        .child(head);
    for block in blocks {
        body = body.child(block);
    }
    scroll(k, "page-scroll", col().w_full().items_center().child(body))
}

/// A vertical scroll viewport that fills what its parent leaves.
pub fn scroll(k: &Kit, key: &str, content: El) -> El {
    use rune_kit::ScrollBar as _;
    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .scroll_bar(k)
        .child(content)
}

/// Wrapped secondary text.
pub fn muted(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .wrap()
}

pub fn section_title(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(theme::SECTION_TITLE)
        .color(k.c.text_base)
        .role("heading")
}

/// A bordered panel. Never nest one inside another: use dividers instead.
pub fn panel(k: &Kit, children: Vec<El>) -> El {
    col()
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .children(children)
}

pub fn icon(k: &Kit, icon: &'static Icon, size: f32) -> El {
    rune::icon(icon, size).color(k.c.icon_muted)
}

/// Nothing here yet: says what the page is for and offers the next step.
pub fn empty(k: &Kit, glyph: &'static Icon, title: &str, detail: &str, action: Option<El>) -> El {
    let mut body = col()
        .w_full()
        .items_center()
        .gap(8.0)
        .py(48.0)
        .child(icon(k, glyph, 28.0))
        .child(
            text(title.to_owned())
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        )
        .child(
            text(detail.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .max_w(420.0),
        );
    if let Some(action) = action {
        body = body.child(el().mt(8.0).child(action));
    }
    body
}

/// Something failed: what happened, and the button that tries again.
pub fn failed(k: &Kit, message: &str, retry: impl Fn(&mut App) + 'static) -> El {
    row()
        .w_full()
        .role("alert")
        .items_center()
        .gap(12.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.danger.bg)
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Try again")
                .variant(ButtonVariant::Neutral)
                .on_press(retry)
                .build(k),
        )
}
