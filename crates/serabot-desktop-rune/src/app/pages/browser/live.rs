//! The live page of one browser: the newest picture, the pointer, wheel and
//! key mapping back to page pixels, and what the page asks of the person.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine;
use rune::{
    Cursor, Drag, El, Image, ImageCache, Key, KeyEvent, Mods, Phase, PointerButton, SurfaceFit,
    TextEdit, Tx, col, el, row, text,
};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};
use serabot_desktop::{
    BrowserInput, BrowserSessionInfo, BrowserViewport, Modifier, MouseAction, MouseButton,
    css_cursor,
};

use crate::app::{App, widgets};

/// How far the pointer travels before a press becomes a drag.
const DRAG_PX: f32 = 4.0;
const TEXT_CHUNK: usize = 2000;
const PASTE_MAX: usize = 20_000;

struct Picture {
    stamp: u64,
    loading: Image,
    shown: Option<Image>,
}

thread_local! {
    static PICTURES: RefCell<(Option<ImageCache>, HashMap<String, Picture>)> =
        RefCell::new((None, HashMap::new()));
}

/// The decoded picture for `key`. Decoding happens off this thread; until the
/// new one is ready the previous one stays up, so the view never flashes.
fn decoded(key: &str, stamp: u64, bytes: impl FnOnce() -> Option<Arc<[u8]>>) -> Option<Image> {
    PICTURES.with_borrow_mut(|(cache, pictures)| {
        let cache = cache.get_or_insert_with(|| ImageCache::new(Arc::new(|| {})));
        if pictures.get(key).is_none_or(|p| p.stamp != stamp) {
            let loading = cache.load(bytes()?);
            let shown = pictures.remove(key).and_then(|p| p.shown);
            pictures.insert(
                key.to_owned(),
                Picture {
                    stamp,
                    loading,
                    shown,
                },
            );
        }
        let picture = pictures.get_mut(key)?;
        if picture.loading.is_ready() {
            picture.shown = Some(picture.loading.clone());
        }
        picture.shown.clone()
    })
}

fn stamp_of(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The newest picture of a browser and the page size its pixels stand for.
/// The stream's frame while it is live (or nothing was polled), else the
/// polled screenshot.
pub fn picture(s: &App, id: &str) -> Option<(Image, f64, f64)> {
    let panel = &s.session.panel;
    let shot = panel.shots.get(id);
    let live = panel.streaming.as_deref() == Some(id) || shot.is_none();
    if let Some(frame) = panel.frames.get(id).filter(|_| live) {
        let image = decoded(id, frame.seq, || Some(Arc::from(frame.jpeg.as_slice())))?;
        return Some((image, f64::from(frame.width), f64::from(frame.height)));
    }
    let uri = shot?;
    let image = decoded(&format!("shot:{id}"), stamp_of(uri), || {
        let data = uri.split_once("base64,")?.1;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?;
        Some(Arc::from(bytes))
    })?;
    let (vw, vh) = panel
        .session(id)
        .and_then(|i| i.viewport)
        .map(|v| (f64::from(v.width), f64::from(v.height)))
        .unwrap_or_else(|| {
            let [w, h] = image.size().unwrap_or([0, 0]);
            (f64::from(w), f64::from(h))
        });
    Some((image, vw, vh))
}

/// Where a point of the element lands on the page. The picture is fitted
/// inside the element; outside it nothing is sent unless a drag is under way,
/// which stays clamped to the page.
pub fn map_point(
    (x, y): (f32, f32),
    (w, h): (f32, f32),
    (iw, ih): (f32, f32),
    (vw, vh): (f64, f64),
    dragging: bool,
) -> Option<(f64, f64)> {
    if w <= 0.0 || h <= 0.0 || iw <= 0.0 || ih <= 0.0 {
        return None;
    }
    let scale = (w / iw).min(h / ih);
    let (cw, ch) = (iw * scale, ih * scale);
    let fx = f64::from((x - (w - cw) / 2.0) / cw);
    let fy = f64::from((y - (h - ch) / 2.0) / ch);
    if !dragging && !((0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy)) {
        return None;
    }
    let tenth = |v: f64| (v * 10.0).round() / 10.0;
    Some((
        tenth(fx.clamp(0.0, 1.0) * vw),
        tenth(fy.clamp(0.0, 1.0) * vh),
    ))
}

pub fn modifiers(mods: Mods) -> Vec<Modifier> {
    [
        (mods.ctrl || mods.cmd && !mods.logo, Modifier::Ctrl),
        (mods.shift, Modifier::Shift),
        (mods.alt, Modifier::Alt),
        (mods.logo, Modifier::Meta),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
    .collect()
}

/// What a key press does to the page.
#[derive(Debug, PartialEq)]
pub enum KeyAction {
    Send(BrowserInput),
    /// Copy the page's selection; `then` is sent too (cut).
    Copy {
        then: Option<BrowserInput>,
    },
    /// Leave it: the paste handler carries the text.
    Paste,
}

pub fn key_action(event: &KeyEvent) -> Option<KeyAction> {
    let key = |name: &str| BrowserInput::Key {
        key: name.to_owned(),
        modifiers: modifiers(event.mods),
    };
    let named = |name: &str| Some(KeyAction::Send(key(name)));
    match &event.key {
        Key::Text(typed) => {
            let mods = event.mods;
            // Ctrl+Alt is AltGr on many layouts: that is typing, not a chord.
            let chord = (mods.ctrl || mods.logo || mods.alt) && !(mods.ctrl && mods.alt);
            let printable = typed.len() == 1 && typed.bytes().all(|b| (b' '..=b'~').contains(&b));
            Some(KeyAction::Send(if chord && printable {
                key(typed)
            } else {
                BrowserInput::Text {
                    text: typed.clone(),
                }
            }))
        }
        Key::Command(letter) => {
            let letter = letter.to_ascii_lowercase();
            let send = BrowserInput::Key {
                key: letter.to_string(),
                modifiers: {
                    let mut list = modifiers(event.mods);
                    if !list.contains(&Modifier::Ctrl) && !list.contains(&Modifier::Meta) {
                        list.insert(0, Modifier::Ctrl);
                    }
                    list
                },
            };
            Some(match letter {
                'v' => KeyAction::Paste,
                'c' => KeyAction::Copy { then: None },
                'x' => KeyAction::Copy { then: Some(send) },
                _ => KeyAction::Send(send),
            })
        }
        Key::Enter => named("Enter"),
        Key::Tab => named("Tab"),
        Key::Escape => named("Escape"),
        Key::Backspace => named("Backspace"),
        Key::Delete => named("Delete"),
        Key::Insert => named("Insert"),
        Key::Up => named("ArrowUp"),
        Key::Down => named("ArrowDown"),
        Key::Left => named("ArrowLeft"),
        Key::Right => named("ArrowRight"),
        Key::Home => named("Home"),
        Key::End => named("End"),
        Key::PageUp => named("PageUp"),
        Key::PageDown => named("PageDown"),
        Key::Function(n @ 1..=12) => named(&format!("F{n}")),
        _ => None,
    }
}

/// Pasted or typed text in pieces the server accepts.
pub fn text_chunks(pasted: &str) -> Vec<String> {
    let chars: Vec<char> = pasted.chars().take(PASTE_MAX).collect();
    chars
        .chunks(TEXT_CHUNK)
        .map(|c| c.iter().collect())
        .collect()
}

#[derive(Default)]
pub struct Live {
    /// The press under way: its button, where it began, and whether it moved.
    press: Option<Press>,
    /// The size last sent to the server, so it is sent on change only.
    sized: Option<(String, u32, u32)>,
    pub answer: TextEdit,
}

#[derive(Clone, Copy)]
struct Press {
    button: MouseButton,
    start: (f64, f64),
    last: (f64, f64),
    moved: bool,
}

fn send(s: &App, id: &str, input: BrowserInput) {
    s.session.send_live_input(id, input);
}

fn drag(s: &mut App, id: &str, natural: (f32, f32), page: (f64, f64), d: &Drag, tx: &mut Tx) {
    let at = |x, y, dragging| map_point((x, y), (d.w, d.h), natural, page, dragging);
    let mods = modifiers(d.press_mods);
    let held = |action, (x, y): (f64, f64), button| BrowserInput::Mouse {
        action,
        x,
        y,
        button: Some(button),
        modifiers: modifiers(d.press_mods),
    };
    match d.phase {
        Phase::Down => {
            let button = match tx.button() {
                PointerButton::Secondary => MouseButton::Right,
                PointerButton::Middle => MouseButton::Middle,
                _ => MouseButton::Left,
            };
            s.ui.browser.live.press = at(d.x, d.y, false).map(|p| Press {
                button,
                start: p,
                last: p,
                moved: false,
            });
        }
        Phase::Move => {
            let Some(mut press) = s.ui.browser.live.press else {
                return;
            };
            let Some(point) = at(d.x, d.y, true) else {
                return;
            };
            if !press.moved {
                if d.dx.hypot(d.dy) <= DRAG_PX {
                    return;
                }
                press.moved = true;
                send(s, id, held(MouseAction::Down, press.start, press.button));
            }
            press.last = point;
            s.ui.browser.live.press = Some(press);
            send(s, id, held(MouseAction::Move, point, press.button));
        }
        Phase::Up => {
            let Some(press) = s.ui.browser.live.press.take() else {
                return;
            };
            if press.moved {
                let point = at(d.x, d.y, true).unwrap_or(press.last);
                send(s, id, held(MouseAction::Up, point, press.button));
            } else if !d.cancelled() {
                let (x, y) = press.start;
                send(
                    s,
                    id,
                    BrowserInput::Click {
                        x,
                        y,
                        button: Some(press.button),
                        count: Some(((d.clicks.max(1) - 1) % 3 + 1) as u8),
                        modifiers: mods,
                    },
                );
            }
        }
    }
}

/// The picture, taking input while the person holds control.
fn stage(s: &App, k: &Kit, info: &BrowserSessionInfo, in_control: bool) -> El {
    let id = info.id.clone();
    let Some((image, vw, vh)) = picture(s, &id) else {
        return col()
            .w_full()
            .grow(1.0)
            .min_h(200.0)
            .items_center()
            .justify_center()
            .fill(k.c.layer_01)
            .radius(k.radius.lg)
            .child(widgets::muted(k, "Waiting for a picture."));
    };
    let natural = {
        let [w, h] = image.size().unwrap_or([0, 0]);
        (w as f32, h as f32)
    };
    let page = (vw, vh);
    let mut picture = el()
        .key("live-picture")
        .w_full()
        .grow(1.0)
        .min_h(200.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01);
    if image.is_ready() {
        picture = picture.pixels_fit(image.pixels(), SurfaceFit::Fit);
    }
    // The bot's own pointer, while the person only watches.
    if let Some(pointer) = info.pointer.as_ref().filter(|_| !in_control) {
        picture = picture.label(format!(
            "Live page. The bot's pointer is at {:.0}, {:.0}: {}",
            pointer.x, pointer.y, pointer.action
        ));
    }
    if !in_control {
        if info.pointer.is_none() {
            picture = picture.label("Live page");
        }
        return picture;
    }
    let size = id.clone();
    let (press, hover, wheel, keys, paste) =
        (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let cursor = info.cursor.as_deref().and_then(css_cursor);
    picture
        .label("Live page. You are in control: click, drag, scroll and type here.")
        .focusable(true)
        .cursor(cursor_of(cursor))
        .border(2.0, k.c.text_accent)
        .pointer_buttons([PointerButton::Secondary, PointerButton::Middle])
        .on_layout(move |s: &mut App, [_, _, w, h]| {
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let viewport = BrowserViewport::clamped(f64::from(w), f64::from(h), 1.0);
            let sized = (size.clone(), viewport.width, viewport.height);
            if s.ui.browser.live.sized.as_ref() != Some(&sized) {
                s.ui.browser.live.sized = Some(sized);
                s.session.send_live_viewport(&size, viewport);
            }
        })
        .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| {
            drag(s, &press, natural, page, d, tx);
        })
        .on_pointer_move_local(move |s: &mut App, e, _| {
            if e.pressing {
                return;
            }
            if let Some((x, y)) = map_point((e.x, e.y), (e.w, e.h), natural, page, false) {
                let input = BrowserInput::Mouse {
                    action: MouseAction::Move,
                    x,
                    y,
                    button: None,
                    modifiers: Vec::new(),
                };
                send(s, &hover, input);
            }
        })
        .on_wheel(move |s: &mut App, e, _| {
            let size = s.ui.browser.live.sized.as_ref();
            let area = size.map_or((0.0, 0.0), |(_, w, h)| (*w as f32, *h as f32));
            let Some((x, y)) = map_point((e.x, e.y), area, natural, page, false) else {
                return true;
            };
            let cap = |v: f32| f64::from(v).clamp(-5000.0, 5000.0);
            // Rune says where content moves; the page wants the scroll delta.
            send(
                s,
                &wheel,
                BrowserInput::Wheel {
                    x: Some(x),
                    y: Some(y),
                    dx: cap(-e.dx),
                    dy: cap(-e.dy),
                },
            );
            true
        })
        .on_key_preview(
            move |s: &mut App, event: &KeyEvent, _| match key_action(event) {
                Some(KeyAction::Send(input)) => {
                    send(s, &keys, input);
                    true
                }
                Some(KeyAction::Copy { then }) => {
                    s.session.copy_from_page(&keys);
                    if let Some(input) = then {
                        send(s, &keys, input);
                    }
                    true
                }
                Some(KeyAction::Paste) | None => false,
            },
        )
        .on_paste(move |s: &mut App, pasted: &str, _| {
            for text in text_chunks(pasted) {
                send(s, &paste, BrowserInput::Text { text });
            }
        })
}

fn cursor_of(name: Option<&str>) -> Cursor {
    match name {
        Some("pointer") => Cursor::Pointer,
        Some("text" | "vertical-text") => Cursor::Text,
        _ => Cursor::Default,
    }
}

fn card(k: &Kit, title: &str) -> El {
    col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_02)
        .role("group")
        .label(title.to_owned())
}

fn say(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.ui).color(k.c.text_base).wrap()
}

fn dialog_card(s: &App, k: &Kit, info: &BrowserSessionInfo, in_control: bool) -> Option<El> {
    let dialog = info.dialog.as_ref()?;
    let busy = s.session.panel.live_busy;
    let prompt = dialog.kind == "prompt";
    let (title, yes, no) = match dialog.kind.as_str() {
        "alert" => ("The page says", "OK", None),
        "beforeunload" => ("Leave this page?", "Leave", Some("Stay")),
        "prompt" => ("The page asks", "OK", Some("Cancel")),
        _ => ("The page asks you to confirm", "OK", Some("Cancel")),
    };
    let message: String = dialog.message.chars().take(2000).collect();
    let initial = dialog.default_prompt.clone().unwrap_or_default();
    let mut block = card(k, title)
        .key(format!("dialog-{}", dialog.id))
        .on_mount(move |s: &mut App, _: &mut Tx| {
            s.ui.browser.live.answer = TextEdit::new(initial.clone());
        })
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
        .child(say(k, message));
    if prompt {
        block = block.child(
            TextInput::new(&s.ui.browser.live.answer)
                .label("Your answer")
                .disabled(!in_control)
                .on_edit(|s: &mut App| &mut s.ui.browser.live.answer)
                .build(k)
                .w_full(),
        );
    }
    let mut buttons = row().gap(8.0);
    if in_control {
        buttons = buttons.child(
            Button::new(yes)
                .variant(ButtonVariant::Submit)
                .disabled(busy)
                .on_press(move |s: &mut App| {
                    let typed = prompt.then(|| {
                        let text = &s.ui.browser.live.answer.text;
                        text.chars().take(2000).collect::<String>()
                    });
                    s.session.panel.answer_dialog(true, typed);
                })
                .build(k)
                .key("dialog-yes"),
        );
        if let Some(no) = no {
            buttons = buttons.child(
                Button::new(no)
                    .variant(ButtonVariant::Ghost)
                    .disabled(busy)
                    .on_press(|s: &mut App| s.session.panel.answer_dialog(false, None))
                    .build(k)
                    .key("dialog-no"),
            );
        }
    } else {
        buttons = buttons.child(
            Button::new("Take control to answer")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut App| s.session.panel.take_over())
                .build(k)
                .key("dialog-take"),
        );
    }
    Some(block.child(buttons))
}

/// Ask for a file on another thread, so the window keeps drawing.
#[cfg(windows)]
fn choose_file(s: &mut App) {
    let chosen = s.ui.browser.chosen.clone();
    s.ui.browser.choosing = true;
    std::thread::spawn(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Choose a file for this page")
            .pick_file();
        let result = picked.map(|path| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // Check the size before reading anything.
            let max = serabot_desktop::MAX_CHOOSER_BYTES as u64;
            let fits =
                std::fs::metadata(&path).is_ok_and(|m| m.is_file() && (1..=max).contains(&m.len()));
            let bytes = if fits {
                std::fs::read(&path).unwrap_or_default()
            } else {
                Vec::new()
            };
            (name, bytes)
        });
        if let Ok(mut slot) = chosen.lock() {
            *slot = Some(result);
        }
    });
}

#[cfg(not(windows))]
fn choose_file(s: &mut App) {
    s.session.panel.browser_error = Some("Choosing a file needs the Windows app.".into());
}

/// Hand the picked file to the page, once the picker thread has answered.
pub fn chosen_file(s: &mut App) {
    let taken = s.ui.browser.chosen.lock().ok().and_then(|mut c| c.take());
    let Some(result) = taken else {
        return;
    };
    s.ui.browser.choosing = false;
    if let Some((name, bytes)) = result {
        s.session.panel.upload_to_page(name, bytes);
    }
}

/// The picture with everything the page asks of the person below it.
pub fn view(s: &App, k: &Kit, info: &BrowserSessionInfo) -> El {
    let panel = &s.session.panel;
    let in_control = panel.user_in_control();
    let busy = panel.live_busy;
    let title = info
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| info.url.clone())
        .unwrap_or_else(|| "Page".into());
    let mut status = vec![if in_control {
        "You are driving"
    } else {
        "Bot is driving"
    }];
    if panel.streaming.as_deref() == Some(info.id.as_str()) {
        status.push("Live stream");
    }
    if info.loading == Some(true) {
        status.push("Loading");
    }
    let mut block = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(title)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(status.join(" · "))
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .role("status"),
                ),
        )
        .child(stage(s, k, info, in_control));

    if let Some(dialog) = dialog_card(s, k, info, in_control) {
        block = block.child(dialog);
    }
    if info.file_chooser.is_some() {
        let mut ask = card(k, "File request").child(say(k, "This page asks for a file."));
        ask = if in_control {
            ask.child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Choose file…")
                            .variant(ButtonVariant::Neutral)
                            .disabled(busy || s.ui.browser.choosing)
                            .on_press(choose_file)
                            .build(k),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Ghost)
                            .disabled(busy)
                            .on_press(|s: &mut App| s.session.panel.cancel_file_chooser())
                            .build(k)
                            .key("chooser-cancel"),
                    ),
            )
        } else {
            ask.child(widgets::muted(k, "Take control to choose one."))
        };
        block = block.child(ask);
    }
    let offer = info
        .download
        .as_ref()
        .filter(|o| panel.saved_offer.as_deref() != Some(o.id.as_str()));
    if let Some(offer) = offer {
        let ask = card(k, "File download").child(say(
            k,
            format!("This page offers {} from {}.", offer.filename, offer.host),
        ));
        let action = if in_control {
            Button::new(format!("Save {} to this PC", offer.filename))
                .disabled(busy)
                .on_press(|s: &mut App| s.session.panel.save_page_download())
        } else {
            Button::new("Take control to save").on_press(|s: &mut App| s.session.panel.take_over())
        };
        block = block.child(
            ask.child(
                row().child(
                    action
                        .variant(ButtonVariant::Neutral)
                        .build(k)
                        .key("download"),
                ),
            ),
        );
    }
    let popup = panel
        .popup
        .as_ref()
        .filter(|(session, _)| session == &info.id)
        .map(|(_, tab)| tab.clone());
    if let Some(tab) = popup {
        block = block.child(
            row().child(
                Button::new("The page opened a new tab. Switch to it")
                    .variant(ButtonVariant::Neutral)
                    .on_press(move |s: &mut App| s.session.panel.switch_tab_or_takeover(&tab))
                    .build(k),
            ),
        );
    }
    if let Some(notice) = &panel.live_notice {
        block = block.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(say(k, notice.clone()).grow(1.0).min_w(0.0).role("status"))
                .child(
                    Button::new("Dismiss")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.session.panel.live_notice = None)
                        .build(k),
                ),
        );
    }
    block
}
