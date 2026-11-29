//! The live browser picture shared by the dock and the focus view (0.74.38).
//!
//! `assets/live_view.js` collects pointer, key, paste and size events from the
//! picture (it needs its rendered size to map them to page pixels) and
//! [`use_live_view_bridge`] hands them to the session, which sends them only
//! while the person holds control. Stream frames are served to the picture by
//! an asset handler from the frame store; they never pass through the
//! console's state. If the picture cannot load that way it falls back to a
//! `data:` address.

use crate::ui::Icon;
use crate::ui_browser::PointerOverlay;
use crate::ui_files::copy_script;
use dioxus::prelude::*;
use serabot_desktop::frame_stream::LiveFrame;
use serabot_desktop::panel::jpeg_data_uri;
use serabot_desktop::session::Session;
use serabot_desktop::{
    BrowserDialog, BrowserInput, BrowserPointer, BrowserViewport, MAX_CHOOSER_BYTES, css_cursor,
};

const SCRIPT: &str = include_str!("../assets/live_view.js");
/// First path segment of a frame's address.
const ASSET: &str = "seraframe";

/// What the script reports.
#[derive(Debug, PartialEq, serde::Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum Report {
    Focus {
        v: bool,
    },
    Input {
        id: String,
        e: BrowserInput,
    },
    Copy {
        id: String,
    },
    Viewport {
        id: String,
        w: f64,
        h: f64,
        dpr: f64,
    },
}

/// Serve the newest frame of a session at `/seraframe/{id}/{seq}`.
#[cfg(windows)]
fn use_frame_assets(session: Signal<Session>) {
    use dioxus::desktop::wry::http::Response;
    dioxus::desktop::use_asset_handler(ASSET, move |request, responder| {
        let id = request.uri().path().split('/').nth(2).unwrap_or_default();
        let frame = session.try_peek().ok().and_then(|s| s.panel.frames.get(id));
        let response = match frame {
            Some(frame) => Response::builder()
                .header("Content-Type", "image/jpeg")
                .header("Cache-Control", "no-store")
                .body(frame.jpeg.to_vec()),
            None => Response::builder().status(404).body(Vec::new()),
        };
        if let Ok(response) = response {
            responder.respond(response);
        }
    });
}

#[cfg(not(windows))]
fn use_frame_assets(_session: Signal<Session>) {}

fn frame_src(id: &str, frame: &LiveFrame, inline: bool) -> String {
    if inline || cfg!(not(windows)) {
        jpeg_data_uri(&frame.jpeg)
    } else {
        format!("/{ASSET}/{id}/{}", frame.seq)
    }
}

/// Run the page script and carry its reports to the session, and put text
/// copied from a page on this PC's clipboard. Mounted once, by the dock.
pub fn use_live_view_bridge(session: Signal<Session>) {
    let mut session = session;
    use_frame_assets(session);
    use_coroutine(move |_: UnboundedReceiver<()>| async move {
        let mut eval = dioxus::document::eval(SCRIPT);
        while let Ok(message) = eval.recv::<serde_json::Value>().await {
            // Only a focus change redraws the console; input must not.
            match serde_json::from_value::<Report>(message) {
                Ok(Report::Focus { v }) => session.write().panel.set_focused(v),
                Ok(Report::Input { id, e }) => session.peek().send_live_input(&id, e),
                Ok(Report::Copy { id }) => session.peek().copy_from_page(&id),
                Ok(Report::Viewport { id, w, h, dpr }) => session
                    .peek()
                    .send_live_viewport(&id, BrowserViewport::clamped(w, h, dpr)),
                Err(_) => {}
            }
        }
    });
    let copied = use_memo(move || session.read().panel.clipboard.clone());
    use_effect(move || {
        if let Some((_, text)) = copied() {
            let _ = dioxus::document::eval(&copy_script(&text));
        }
    });
}

/// The picture itself: the stream's newest frame, else the polled screenshot.
#[component]
fn LiveImage(session: Signal<Session>, id: String, img_id: String, cursor: String) -> Element {
    let mut newest = use_signal(|| 0u64);
    use_future(move || {
        let mut changes = session.peek().panel.frames.subscribe();
        async move {
            while changes.changed().await.is_ok() {
                let seq = *changes.borrow_and_update();
                newest.set(seq);
            }
        }
    });
    // The frame address failed to load once: send the bytes inline instead.
    let mut inline = use_signal(|| false);
    let _ = newest();
    let (src, size, streamed) = {
        let s = session.read();
        let shot = s.panel.shots.get(&id).cloned();
        let live = s.panel.streaming.as_deref() == Some(id.as_str()) || shot.is_none();
        match s.panel.frames.get(&id).filter(|_| live) {
            Some(frame) => (
                frame_src(&id, &frame, inline()),
                Some((frame.width, frame.height)),
                true,
            ),
            None => (
                shot.unwrap_or_default(),
                s.panel
                    .session(&id)
                    .and_then(|i| i.viewport)
                    .map(|v| (v.width, v.height)),
                false,
            ),
        }
    };
    let (vw, vh) = size.map_or_else(Default::default, |(w, h)| (w.to_string(), h.to_string()));
    rsx! {
        img {
            id: "{img_id}",
            class: "dock-shot",
            alt: "Live view of the page",
            draggable: false,
            style: if cursor.is_empty() { String::new() } else { format!("cursor: {cursor}") },
            "data-vw": "{vw}",
            "data-vh": "{vh}",
            src: "{src}",
            onerror: move |_| {
                if streamed && !inline() {
                    inline.set(true);
                }
            },
        }
    }
}

/// The page's own alert, confirm or prompt, answered from here.
#[component]
fn DialogSheet(session: Signal<Session>, dialog: BrowserDialog, in_control: bool) -> Element {
    let mut session = session;
    let initial = dialog.default_prompt.clone().unwrap_or_default();
    let mut answer = use_signal(move || initial);
    let busy = session.read().panel.live_busy;
    let prompt = dialog.kind == "prompt";
    let (title, yes, no) = match dialog.kind.as_str() {
        "alert" => ("The page says", "OK", None),
        "beforeunload" => ("Leave this page?", "Leave", Some("Stay")),
        "prompt" => ("The page asks", "OK", Some("Cancel")),
        _ => ("The page asks you to confirm", "OK", Some("Cancel")),
    };
    let message: String = dialog.message.chars().take(2000).collect();
    rsx! {
        div { class: "live-card live-dialog", role: "alertdialog", "aria-label": "{title}",
            strong { "{title}" }
            p { class: "live-dialog-text", "{message}" }
            if prompt {
                input {
                    class: "input",
                    "aria-label": "Your answer",
                    maxlength: "2000",
                    disabled: !in_control,
                    value: "{answer}",
                    oninput: move |event| answer.set(event.value()),
                }
            }
            div { class: "live-card-actions",
                if in_control {
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: busy,
                        onclick: move |_| {
                            let text = prompt.then(|| answer.peek().clone());
                            session.write().panel.answer_dialog(true, text);
                        },
                        "{yes}"
                    }
                    if let Some(no) = no {
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            disabled: busy,
                            onclick: move |_| session.write().panel.answer_dialog(false, None),
                            "{no}"
                        }
                    }
                } else {
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        onclick: move |_| session.write().panel.take_over(),
                        "Take control to answer"
                    }
                }
            }
        }
    }
}

/// Pick a file on this PC and give it to the page.
#[cfg(windows)]
fn choose_file(mut session: Signal<Session>) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Choose a file for this page")
        .pick_file()
    else {
        return;
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Check the size before reading anything.
    let fits = std::fs::metadata(&path)
        .is_ok_and(|m| m.is_file() && (1..=MAX_CHOOSER_BYTES as u64).contains(&m.len()));
    let bytes = if fits {
        std::fs::read(&path).unwrap_or_default()
    } else {
        Vec::new()
    };
    session.write().panel.upload_to_page(name, bytes);
}

#[cfg(not(windows))]
fn choose_file(mut session: Signal<Session>) {
    let _ = MAX_CHOOSER_BYTES;
    session.write().panel.browser_error = Some("Choosing a file needs the Windows app.".into());
}

/// The live page of one browser with everything it asks of the person: the
/// picture, the loading bar, dialogs, file requests, downloads and popups.
/// `stage` is `dock-stage` or `focus-stage`.
#[component]
pub fn LiveView(
    session: Signal<Session>,
    id: String,
    stage: String,
    img: String,
    in_control: bool,
    pointer: Option<BrowserPointer>,
) -> Element {
    let mut session = session;
    let (info, popup, notice, busy, saved) = {
        let s = session.read();
        (
            s.panel.session(&id).cloned(),
            s.panel
                .popup
                .as_ref()
                .filter(|(session, _)| session == &id)
                .map(|(_, tab)| tab.clone()),
            s.panel.live_notice.clone(),
            s.panel.live_busy,
            s.panel.saved_offer.clone(),
        )
    };
    let loading = info.as_ref().and_then(|i| i.loading).unwrap_or(false);
    let cursor = info
        .as_ref()
        .and_then(|i| i.cursor.as_deref())
        .filter(|_| in_control)
        .and_then(css_cursor)
        .unwrap_or_default()
        .to_owned();
    let dialog = info.as_ref().and_then(|i| i.dialog.clone());
    let chooser = info.as_ref().is_some_and(|i| i.file_chooser.is_some());
    let download = info
        .as_ref()
        .and_then(|i| i.download.clone())
        .filter(|offer| saved.as_deref() != Some(offer.id.as_str()));
    // 0.74.39: the chrome strip on top of the picture — what the page is, who
    // is driving, whether the stream is live, and a reload while you drive.
    let chrome_title = info
        .as_ref()
        .and_then(|i| i.title.clone().filter(|t| !t.trim().is_empty()))
        .or_else(|| info.as_ref().and_then(|i| i.url.clone()))
        .unwrap_or_else(|| "Page".into());
    let streaming = {
        let s = session.read();
        s.panel.streaming.as_deref() == Some(id.as_str())
    };
    rsx! {
        div {
            id: "{stage}",
            class: if in_control { "dock-stage taking-control control" } else { "dock-stage" },
            tabindex: if in_control { 0 } else { -1 },
            "data-control": if in_control { "user" } else { "bot" },
            "data-session": "{id}",
            "aria-label": if in_control { "Live page. You are in control: click, drag, scroll and type here." } else { "Live page" },
            div { class: "live-chrome",
                span { class: "live-chrome-title", title: "{chrome_title}", "{chrome_title}" }
                span {
                    class: if in_control { "chip ok live-chrome-chip" } else { "chip live-chrome-chip" },
                    if in_control { "You are driving" } else { "Bot is driving" }
                }
                if streaming {
                    span { class: "chip live-chrome-chip", "Live stream" }
                }
                if in_control {
                    button {
                        class: "btn ghost sm live-chrome-btn",
                        r#type: "button",
                        disabled: busy,
                        title: "Reload this tab",
                        "aria-label": "Reload this tab",
                        onclick: move |_| {
                            session
                                .write()
                                .panel
                                .history_or_takeover(serabot_desktop::BrowserHistory::Reload);
                        },
                        Icon { name: "refresh", size: 13 }
                        span { class: "live-chip-text", "Reload" }
                    }
                }
            }
            if loading {
                div { class: "live-loading", role: "progressbar", "aria-label": "Page is loading" }
            }
            LiveImage { key: "{id}", session, id: id.clone(), img_id: img, cursor }
            if in_control {
                textarea {
                    class: "live-sink",
                    "aria-label": "Type into the page",
                    autocomplete: "off",
                    spellcheck: "false",
                    tabindex: "-1",
                }
            } else {
                PointerOverlay { pointer }
            }
            div { class: "live-tray",
                if let Some(dialog) = dialog {
                    DialogSheet { key: "{dialog.id}", session, dialog, in_control }
                }
                if chooser {
                    div { class: "live-card", role: "group", "aria-label": "File request",
                        span { "This page asks for a file." }
                        div { class: "live-card-actions",
                            if in_control {
                                button {
                                    class: "btn primary sm",
                                    r#type: "button",
                                    disabled: busy,
                                    onclick: move |_| choose_file(session),
                                    "Choose file\u{2026}"
                                }
                                button {
                                    class: "btn ghost sm",
                                    r#type: "button",
                                    disabled: busy,
                                    onclick: move |_| session.write().panel.cancel_file_chooser(),
                                    "Cancel"
                                }
                            } else {
                                span { class: "caption", "Take control to choose one." }
                            }
                        }
                    }
                }
                if let Some(offer) = download.as_ref().filter(|_| !in_control) {
                    div { class: "live-card", role: "group", "aria-label": "File download",
                        span { "This page offers {offer.filename}." }
                        div { class: "live-card-actions",
                            button {
                                class: "btn primary sm",
                                r#type: "button",
                                onclick: move |_| session.write().panel.take_over(),
                                "Take control to save"
                            }
                        }
                    }
                }
                if let Some(offer) = download.filter(|_| in_control) {
                    button {
                        class: "btn sm live-chip",
                        r#type: "button",
                        disabled: busy,
                        title: "{offer.filename} from {offer.host}",
                        onclick: move |_| session.write().panel.save_page_download(),
                        Icon { name: "download", size: 14 }
                        span { class: "live-chip-text", "Save {offer.filename} to this PC" }
                    }
                }
                if let Some(tab) = popup {
                    button {
                        class: "btn sm live-chip",
                        r#type: "button",
                        onclick: move |_| session.write().panel.switch_tab_or_takeover(&tab),
                        "The page opened a new tab. Switch to it"
                    }
                }
                if let Some(text) = notice {
                    button {
                        class: "btn ghost sm live-chip",
                        r#type: "button",
                        title: "Dismiss",
                        onclick: move |_| session.write().panel.live_notice = None,
                        span { class: "live-chip-text", "{text}" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_reports_parse_as_contract_inputs() {
        let report: Report = serde_json::from_value(serde_json::json!({
            "t": "input", "id": "default",
            "e": {"type": "click", "x": 1.5, "y": 2.0, "button": "right", "count": 2,
                  "modifiers": ["ctrl"]}
        }))
        .unwrap();
        assert!(matches!(
            report,
            Report::Input {
                e: BrowserInput::Click { count: Some(2), .. },
                ..
            }
        ));
        for e in [
            serde_json::json!({"type":"mouse","action":"move","x":1,"y":1,"modifiers":[]}),
            serde_json::json!({"type":"wheel","x":1,"y":1,"dx":0,"dy":4}),
            serde_json::json!({"type":"key","key":"F5","modifiers":["shift"]}),
            serde_json::json!({"type":"text","text":"é"}),
        ] {
            let input: BrowserInput = serde_json::from_value(e.clone()).expect("input");
            assert!(
                serabot_desktop::validate_browser_input(&input).is_ok(),
                "{e}"
            );
        }
    }

    #[test]
    fn live_view_chrome_has_its_styles() {
        // 0.74.39: the chrome strip (title, driver chip, reload) is styled in
        // one block of app.css.
        let css = include_str!("../assets/app.css");
        for needle in [
            "\n.live-chrome {",
            "\n.live-chrome-title {",
            "\n.live-chrome-chip {",
            "\n.live-chrome-btn {",
        ] {
            assert!(css.contains(needle), "missing chrome rule: {needle}");
        }
    }

    #[test]
    fn script_covers_the_live_view_gestures() {
        for needle in [
            "window.__serabotDockInit",
            "focus-stage",
            "dock-stage",
            "setPointerCapture",
            "contextmenu",
            "compositionend",
            "paste",
            "ResizeObserver",
            "devicePixelRatio",
            "t: 'copy'",
            "dock-click-ripple",
        ] {
            assert!(SCRIPT.contains(needle), "{needle}");
        }
    }
}
