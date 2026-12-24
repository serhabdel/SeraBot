//! The toolbar, the filters and the files themselves.

use rune::{El, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Progress, SegmentedControl, Skeleton, TextInput};
use serabot_desktop::bot_library::{self, DateFilter, KindFilter, LibraryItem, SortOrder};
use serabot_desktop::session::humanize_label;

use super::detail::{self, is_image};
use super::{PAGE, State, Thumb, data, visible};
use crate::app::{App, icons, widgets};

const CARD: f32 = 238.0;

fn grid_mode(s: &App) -> bool {
    s.session.prefs.library_view_mode == "grid"
}

fn set_mode(app: &mut App, grid: bool) {
    let mut prefs = app.session.prefs.clone();
    prefs.library_view_mode = if grid { "grid" } else { "list" }.to_owned();
    app.session.set_prefs(prefs);
}

fn mirror_line(k: &Kit, state: &State) -> El {
    let value = match &state.onedrive {
        None => "OneDrive mirror: checking".to_owned(),
        Some(o) if o.mirror && o.connected => format!("OneDrive mirror: on ({})", o.folder),
        Some(o) if o.mirror => {
            "OneDrive mirror: not connected. Connect OneDrive under Integrations.".to_owned()
        }
        Some(_) => "OneDrive mirror: off".to_owned(),
    };
    widgets::muted(k, &value)
}

fn banner(k: &Kit, key: &str, value: &str, danger: bool, close: fn(&mut App)) -> El {
    let tone = if danger { k.c.danger.fg } else { k.c.text_base };
    let fill = if danger { k.c.danger.bg } else { k.c.layer_02 };
    row()
        .key(key.to_owned())
        .w_full()
        .role(if danger { "alert" } else { "status" })
        .items_center()
        .gap(12.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(fill)
        .child(
            text(value.to_owned())
                .font(k.ty.ui)
                .color(tone)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Ghost)
                .on_press(close)
                .build(k),
        )
}

fn failed(k: &Kit, message: &str) -> El {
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
                .on_press(|s: &mut App, tx: &mut Tx| data::load(s, tx))
                .build(k)
                .key("library-retry"),
        )
}

fn upload_progress(k: &Kit, upload: &data::Upload) -> El {
    let finished = upload.done + upload.failed;
    let label = format!(
        "Uploading {} of {}: {}",
        (finished + 1).min(upload.total),
        upload.total,
        upload.current
    );
    col()
        .w_full()
        .gap(8.0)
        .role("status")
        .child(widgets::muted(k, &label))
        .child(Progress::new(Some(finished as f32 / upload.total.max(1) as f32)).build(k))
}

fn chip(k: &Kit, key: String, label: &str, on: bool, pick: impl Fn(&mut App) + 'static) -> El {
    Button::new(label)
        .variant(if on {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Ghost
        })
        .on_press(pick)
        .build(k)
        .a11y_selected(on)
        .key(key)
}

fn toolbar(s: &App, k: &Kit) -> El {
    let state = &s.ui.library;
    let sorts: Vec<&str> = SortOrder::ALL.iter().map(|o| o.label()).collect();
    let kinds: Vec<&str> = KindFilter::ALL.iter().map(|o| o.label()).collect();
    let first = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            col().grow(1.0).min_w(200.0).child(
                TextInput::new(&state.search)
                    .placeholder("Search files")
                    .label("Search files")
                    .width(None)
                    .on_edit(|s: &mut App| &mut s.ui.library.search)
                    .build(k)
                    .key("library-search"),
            ),
        )
        .child(
            SegmentedControl::new(&sorts, SortOrder::ALL.iter().position(|o| *o == state.sort))
                .key("library-sort")
                .label("Sort by")
                .fit()
                .on_pick(|s: &mut App, i, _| s.ui.library.sort = SortOrder::ALL[i])
                .build(k),
        )
        .child(
            SegmentedControl::new(&["List", "Grid"], Some(usize::from(grid_mode(s))))
                .key("library-view")
                .label("View")
                .fit()
                .on_pick(|s: &mut App, i, _| set_mode(s, i == 1))
                .build(k),
        );
    let mut second = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            SegmentedControl::new(&kinds, KindFilter::ALL.iter().position(|o| *o == state.kind))
                .key("library-kind")
                .label("Kind of file")
                .fit()
                .as_tabs()
                .on_pick(|s: &mut App, i, _| {
                    s.ui.library.kind = KindFilter::ALL[i];
                    s.ui.library.shown = PAGE;
                })
                .build(k),
        );
    for (i, date) in DateFilter::ALL.into_iter().enumerate() {
        second = second.child(chip(
            k,
            format!("date-{i}"),
            date.label(),
            state.date == date,
            move |s: &mut App| {
                s.ui.library.date = date;
                s.ui.library.shown = PAGE;
            },
        ));
    }
    let mut block = col().w_full().gap(8.0).child(first).child(second);
    if !state.collections.is_empty() {
        let mut chips = row()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(widgets::muted(k, "Collection"))
            .child(chip(
                k,
                "collection-all".to_owned(),
                "All",
                state.collection.is_none(),
                |s: &mut App| s.ui.library.collection = None,
            ));
        for collection in &state.collections {
            let id = collection.id.clone();
            let mut pill = chip(
                k,
                format!("collection-{id}"),
                &collection.name,
                state.collection.as_ref() == Some(&id),
                move |s: &mut App| s.ui.library.collection = Some(id.clone()),
            );
            if !collection.description.is_empty() {
                pill = pill.label(format!("{}: {}", collection.name, collection.description));
            }
            chips = chips.child(pill);
        }
        block = block.child(chips);
    }
    block
}

fn tag_names(state: &State, id: &str) -> Vec<String> {
    state.tags.get(id).map_or_else(Vec::new, |ids| {
        ids.iter()
            .filter_map(|c| state.collections.iter().find(|x| &x.id == c))
            .map(|c| c.name.clone())
            .collect()
    })
}

fn origin(item: &LibraryItem) -> &'static str {
    if item.generated() { "Made by bots" } else { "Uploaded" }
}

fn badge_text(item: &LibraryItem) -> String {
    let ext = item.extension().to_ascii_uppercase();
    if ext.is_empty() || ext.len() > 5 {
        "FILE".to_owned()
    } else {
        ext
    }
}

fn type_tile(k: &Kit, item: &LibraryItem, width: f32, height: f32) -> El {
    let glyph = if is_image(item) {
        &icons::IMAGE
    } else {
        &icons::PAPERCLIP
    };
    let mut tile = col()
        .w(width)
        .h(height)
        .items_center()
        .justify_center()
        .gap(4.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_02);
    if height > 60.0 {
        tile = tile.child(widgets::icon(k, glyph, 24.0));
    }
    tile.child(
        text(badge_text(item))
            .font(k.ty.small_medium)
            .color(k.c.text_muted),
    )
}

/// What a press on a file does: pictures open full size, the rest the dialog.
fn activate(app: &mut App, tx: &mut Tx, id: &str) {
    let media = app
        .ui
        .library
        .items
        .iter()
        .any(|i| i.id == id && is_image(i));
    if media {
        detail::view_image(app, tx, id);
    } else {
        detail::open(app, tx, id);
    }
}

fn attach_button(k: &Kit, state: &State, item: &LibraryItem) -> El {
    let id = item.id.clone();
    Button::new("Attach")
        .variant(ButtonVariant::Ghost)
        .disabled(state.attaching)
        .on_press(move |s: &mut App, tx: &mut Tx| data::attach(s, tx, &id))
        .build(k)
        .label(format!("Attach {} to chat", item.label()))
        .key(format!("attach-{}", item.id))
}

fn list_row(k: &Kit, state: &State, item: &LibraryItem) -> El {
    let id = item.id.clone();
    let mut meta = format!("{} · {}", origin(item), item.day());
    let tags = tag_names(state, &item.id);
    if !tags.is_empty() {
        meta.push_str(&format!(" · {}", tags.join(", ")));
    }
    let open = row()
        .key(format!("row-{}", item.id))
        .role("button")
        .label(format!("{}, {meta}", item.label()))
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(48.0)
        .items_center()
        .gap(12.0)
        .px(8.0)
        .radius(k.radius.md)
        .hover_fill(k.c.hover)
        .on_press(move |s: &mut App, tx: &mut Tx| activate(s, tx, &id))
        .child(type_tile(k, item, 44.0, 32.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(item.label())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(meta)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        );
    let id = item.id.clone();
    row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(open)
        .child(attach_button(k, state, item))
        .child(
            Button::new("Details")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut App, tx: &mut Tx| detail::open(s, tx, &id))
                .build(k)
                .label(format!("Details of {}", item.label()))
                .key(format!("details-{}", item.id)),
        )
}

fn card(s: &App, k: &Kit, item: &LibraryItem, wants_thumb: bool) -> El {
    let state = &s.ui.library;
    let inner = CARD - 18.0;
    let thumb = match state.thumbs.get(&item.id) {
        Some(Thumb::Ready(pixels)) => el()
            .pixels_fit(pixels, SurfaceFit::Fill)
            .w(inner)
            .h(124.0)
            .radius(k.radius.sm)
            .clip_rounded(k.radius.sm),
        _ => type_tile(k, item, inner, 124.0),
    };
    let id = item.id.clone();
    let title = item
        .conversation_title
        .clone()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| humanize_label(&item.tool));
    let line = |value: String| {
        text(value)
            .font(k.ty.small)
            .color(k.c.text_muted)
            .truncate()
            .w_full()
    };
    let face = col()
        .key(format!("card-{}", item.id))
        .role("button")
        .label(format!("{}, {}", item.label(), origin(item)))
        .focusable(true)
        .w_full()
        .gap(4.0)
        .radius(k.radius.sm)
        .hover_fill(k.c.hover)
        .on_press(move |s: &mut App, tx: &mut Tx| activate(s, tx, &id))
        .child(thumb)
        .child(
            text(item.label())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(line(format!(
            "{} · {} · {}",
            origin(item),
            item.day(),
            bot_library::human_size(item.size_bytes).unwrap_or_default()
        )))
        .child(line(title))
        .child(line(tag_names(state, &item.id).join(", ")));
    let open = item.id.clone();
    let details = item.id.clone();
    let mut tile = col()
        .key(format!("tile-{}", item.id))
        .w(CARD)
        .gap(8.0)
        .padding(8.0)
        .radius(k.radius.lg)
        .border(1.0, k.c.border_weak)
        .child(face)
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(
                    Button::new("Open")
                        .variant(ButtonVariant::Neutral)
                        .disabled(s.session.downloading)
                        .on_press(move |s: &mut App| s.session.open_artifact(open.clone()))
                        .build(k)
                        .label(format!("Open {}", item.label()))
                        .key(format!("open-{}", item.id)),
                )
                .child(attach_button(k, state, item))
                .child(
                    Button::new("Details")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut App, tx: &mut Tx| detail::open(s, tx, &details))
                        .build(k)
                        .label(format!("Details of {}", item.label()))
                        .key(format!("details-{}", item.id)),
                ),
        );
    if wants_thumb {
        let id = item.id.clone();
        tile = tile.on_mount(move |s: &mut App, tx: &mut Tx| data::want_thumb(s, tx, &id));
    }
    tile
}

fn files(s: &App, k: &Kit, items: &[&LibraryItem], today: &str) -> El {
    let state = &s.ui.library;
    let grouped = state.sort != SortOrder::Name;
    let grid = grid_mode(s);
    let mut pictures = 0usize;
    let mut out = col().w_full().gap(if grid { 12.0 } else { 2.0 });
    let mut group = String::new();
    let mut line = row().w_full().flex_wrap().gap(12.0);
    let mut in_line = false;
    for item in items.iter().take(state.shown) {
        if grouped {
            let heading = bot_library::date_group(item.day(), today).to_string();
            if heading != group {
                if in_line {
                    out = out.child(line);
                    line = row().w_full().flex_wrap().gap(12.0);
                    in_line = false;
                }
                out = out.child(
                    text(heading.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .pt(8.0)
                        .role("heading"),
                );
                group = heading;
            }
        }
        if grid {
            let wants = is_image(item)
                && pictures < data::MAX_THUMBS
                && item.size_bytes.unwrap_or(0) <= data::MAX_THUMB_SOURCE;
            if wants {
                pictures += 1;
            }
            line = line.child(card(s, k, item, wants));
            in_line = true;
        } else {
            out = out.child(list_row(k, state, item));
        }
    }
    if in_line {
        out = out.child(line);
    }
    if items.len() > state.shown {
        out = out.child(
            row().w_full().justify_center().pt(8.0).child(
                Button::new(format!("Show more ({} left)", items.len() - state.shown))
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut App| s.ui.library.shown += PAGE)
                    .build(k)
                    .key("library-more"),
            ),
        );
    }
    out
}

pub fn blocks(s: &App, k: &Kit, today: &str) -> Vec<El> {
    let state = &s.ui.library;
    let mut blocks = vec![mirror_line(k, state)];
    if let Some(upload) = &state.upload {
        blocks.push(upload_progress(k, upload));
    }
    if let Some(notice) = &state.notice {
        blocks.push(banner(k, "library-notice", notice, false, |s| {
            s.ui.library.notice = None
        }));
    }
    if let Some(error) = &state.error {
        blocks.push(banner(k, "library-error", error, true, |s| {
            s.ui.library.error = None
        }));
    }
    if let Some(error) = &state.load_error {
        blocks.push(failed(k, error));
    }
    if !state.loaded {
        if state.loading {
            blocks.push(
                col()
                    .w_full()
                    .gap(12.0)
                    .label("Loading the library")
                    .child(widgets::muted(k, "Loading the library"))
                    .child(Skeleton::new().height(48.0).lines(4).build(k)),
            );
        }
        return blocks;
    }
    if state.items.is_empty() {
        blocks.push(widgets::empty(
            k,
            &icons::LIBRARY,
            "Nothing here yet",
            "Files your bots make in any chat and files you upload will show up here.",
            Some(
                Button::new("Upload a file")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|_: &mut App, tx: &mut Tx| data::pick_uploads(tx))
                    .build(k)
                    .key("library-first-upload"),
            ),
        ));
        return blocks;
    }
    blocks.push(toolbar(s, k));
    let items = visible(state, today);
    if items.is_empty() {
        blocks.push(widgets::empty(
            k,
            &icons::SEARCH,
            "No files match these filters",
            "Change the search or the filters to see more.",
            Some(
                Button::new("Reset filters")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut App| {
                        let state = &mut s.ui.library;
                        state.search.clear();
                        state.kind = KindFilter::default();
                        state.date = DateFilter::default();
                        state.collection = None;
                    })
                    .build(k)
                    .key("library-reset"),
            ),
        ));
    } else {
        blocks.push(files(s, k, &items, today));
    }
    blocks
}
