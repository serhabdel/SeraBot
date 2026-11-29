//! Right-hand dock (design B, contract section 3): the live server browser.
//!
//! The dock is always mounted so it can slide in from, and leave towards, the
//! right edge. `PanelState` (see `panel.rs`) polls `GET /v1/browser/sessions` every two
//! seconds while the window is focused, flips the dock open while the acting
//! user has an active session, and polls the screenshot at most twice a
//! second while the dock is visible and no frame stream is live. The picture
//! and its input are `ui_live_view.rs`, whose bridge this always-mounted dock
//! runs.

use crate::ui::Icon;
use crate::ui_files::{CONFIRM_RESET_JS, copy_script};
use crate::ui_live_view::{LiveView, use_live_view_bridge};
use dioxus::prelude::*;
use serabot_desktop::session::{Section, Session};
use serabot_desktop::{BrowserController, BrowserHistory, BrowserInput};

/// The browser dock.
#[component]
pub fn BrowserDock(session: Signal<Session>) -> Element {
    let mut session = session;
    use_live_view_bridge(session);

    let mut editing = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let mut more_open = use_signal(|| false);
    let mut copied_url = use_signal(|| false);

    let (
        open,
        in_control,
        busy,
        autofill_busy,
        autofill_feedback,
        info,
        has_picture,
        profile,
        error,
        bot_name,
        dock_pointer,
    ) = {
        let s = session.read();
        let driving = s
            .panel
            .session(&s.panel.dock_profile)
            .and_then(|session| session.bot.clone())
            .or_else(|| {
                s.state
                    .listed_bots
                    .iter()
                    .find(|bot| bot.role == "orchestrator")
                    .map(|bot| bot.id.clone())
            });
        let bot_name = driving
            .map(|bot| s.bot_display_name(&bot))
            .unwrap_or_else(|| "The bot".to_owned());
        (
            s.panel.open(),
            s.panel.user_in_control(),
            s.panel.control_busy,
            s.panel.autofill_busy,
            s.panel.autofill_feedback.clone(),
            s.panel.info.clone(),
            s.panel.has_picture(&s.panel.dock_profile),
            s.panel.dock_profile.clone(),
            s.panel.browser_error.clone(),
            bot_name,
            s.panel
                .session(&s.panel.dock_profile)
                .and_then(|session| session.pointer.clone()),
        )
    };
    let active = open && info.as_ref().is_some_and(|i| i.active);
    let url = info
        .as_ref()
        .and_then(|i| i.url.clone())
        .unwrap_or_default();
    let is_https = url.starts_with("https://");
    let title = info
        .as_ref()
        .and_then(|i| i.title.clone())
        .filter(|t| !t.trim().is_empty());
    let controller = info.as_ref().map(|i| i.controller);
    let (pill_class, pill_label) = match (active, controller) {
        (true, Some(BrowserController::User)) => ("pill warn", "you"),
        (true, _) => ("pill ok", "bot"),
        _ => ("pill", "idle"),
    };
    let control_text = match (active, controller) {
        (true, Some(BrowserController::User)) => {
            "You're in control: click and type in the page. The bot is paused.".to_owned()
        }
        (true, _) => format!("{bot_name} is using the browser."),
        _ => "Nobody is using the browser.".to_owned(),
    };
    let has_shot = active && has_picture;
    let url_shown = if editing() { draft() } else { url.clone() };

    rsx! {
        aside {
            class: if open { "dock-slot open" } else { "dock-slot" },
            "aria-label": "Browser",
            div { class: "dock",
                div { class: "dock-head",
                    strong { class: "dock-title", "Browser" }
                    span { class: "{pill_class}", role: "status", "{pill_label}" }
                    div { class: "dock-head-actions",
                        if in_control && !url.is_empty() {
                            button {
                                class: "btn icon ghost sm",
                                r#type: "button",
                                title: "Reload page",
                                "aria-label": "Reload page",
                                onclick: {
                                    let reload_url = url.clone();
                                    move |_| {
                                        session
                                            .write()
                                            .panel
                                            .send_input(BrowserInput::Navigate { url: reload_url.clone() });
                                    }
                                },
                                Icon { name: "refresh", size: 14 }
                            }
                        }
                        if !url.is_empty() {
                            button {
                                class: "btn icon ghost sm",
                                r#type: "button",
                                title: if copied_url() { "Copied" } else { "Copy URL" },
                                "aria-label": "Copy URL",
                                onclick: {
                                    let url_copy = url.clone();
                                    move |_| {
                                        let _ = document::eval(&copy_script(&url_copy));
                                        copied_url.set(true);
                                        spawn(async move {
                                            let mut eval = document::eval(CONFIRM_RESET_JS);
                                            let _ = eval.recv::<bool>().await;
                                            copied_url.set(false);
                                        });
                                    }
                                },
                                Icon { name: if copied_url() { "check" } else { "copy" }, size: 14 }
                            }
                        }
                        button {
                            class: "btn icon ghost sm",
                            r#type: "button",
                            title: "Open full Browser view",
                            "aria-label": "Open full Browser view",
                            onclick: move |_| session.write().open_section(Section::Browser),
                            Icon { name: "maximize", size: 14 }
                        }
                        button {
                            class: "btn icon ghost sm",
                            r#type: "button",
                            title: "Hide browser dock",
                            "aria-label": "Hide browser dock",
                            onclick: move |_| session.write().panel.hide(),
                            Icon { name: "x", size: 14 }
                        }
                    }
                }
                p { class: "dock-status caption", "aria-live": "polite", "{control_text}" }
                div { class: "browser-toolbar dock-toolbar", role: "toolbar", "aria-label": "Dock navigation",
                    button {
                        class: "icon-btn sm",
                        r#type: "button",
                        title: "Back",
                        "aria-label": "Back",
                        disabled: !active,
                        onclick: move |_| session.write().panel.history_or_takeover(BrowserHistory::Back),
                        Icon { name: "chevron-left", size: 14 }
                    }
                    button {
                        class: "icon-btn sm",
                        r#type: "button",
                        title: "Forward",
                        "aria-label": "Forward",
                        disabled: !active,
                        onclick: move |_| session.write().panel.history_or_takeover(BrowserHistory::Forward),
                        Icon { name: "chevron-right", size: 14 }
                    }
                    button {
                        class: "icon-btn sm",
                        r#type: "button",
                        title: "Reload",
                        "aria-label": "Reload",
                        disabled: !active,
                        onclick: move |_| session.write().panel.history_or_takeover(BrowserHistory::Reload),
                        Icon { name: "refresh", size: 14 }
                    }
                    div { class: "dock-url editable",
                        span {
                            class: if is_https { "omnibox-lock secure" } else { "omnibox-lock" },
                            title: if is_https { "Secure HTTPS connection" } else { "Not HTTPS" },
                            Icon { name: if is_https { "lock" } else { "globe" }, size: 13 }
                        }
                        input {
                            class: "dock-address",
                            "aria-label": "Address or search",
                            placeholder: "Enter URL or search\u{2026}",
                            disabled: !active,
                            value: "{url_shown}",
                            onfocus: move |_| {
                                draft.set(session.read().panel.info.as_ref().and_then(|i| i.url.clone()).unwrap_or_default());
                                editing.set(true);
                            },
                            onblur: move |_| editing.set(false),
                            oninput: move |event| draft.set(event.value()),
                            onkeydown: move |event: KeyboardEvent| {
                                event.stop_propagation();
                                if event.key() == Key::Escape {
                                    let original = session
                                        .read()
                                        .panel
                                        .info
                                        .as_ref()
                                        .and_then(|i| i.url.clone())
                                        .unwrap_or_default();
                                    draft.set(original);
                                    editing.set(false);
                                } else if event.key() == Key::Enter
                                    && session.write().panel.navigate_omnibox(&draft())
                                {
                                    editing.set(false);
                                }
                            },
                        }
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        title: "Autofill matching credentials from Vault",
                        "aria-label": "Autofill from Vault",
                        disabled: !active || autofill_busy,
                        onclick: move |_| session.write().panel.autofill_browser(),
                        Icon { name: "key", size: 13 }
                    }
                }
                if let Some(title) = title.clone() {
                    div { class: "dock-title-line caption", title: "{title}", "{title}" }
                }
                div {
                    class: if !has_shot { "dock-view" } else if in_control { "dock-view has-shot driving" } else { "dock-view has-shot" },
                    if has_shot {
                        LiveView {
                            session,
                            id: profile,
                            stage: "dock-stage",
                            img: "dock-shot",
                            in_control,
                            pointer: dock_pointer,
                        }
                    } else if active {
                        div { class: "empty",
                            div { class: "skeleton", style: "width: 100%; height: 100%; min-height: 180px;", " " }
                        }
                    } else {
                        div { class: "empty",
                            div { class: "empty-icon", Icon { name: "globe", size: 20 } }
                            h2 { class: "empty-title", "No browser session" }
                            p { class: "empty-text",
                                "When a bot opens a page in the server browser, it shows up here live."
                            }
                        }
                    }
                }
                if let Some(feedback) = autofill_feedback {
                    div { class: "vault-notice dock-autofill-notice", role: "status",
                        Icon { name: "key", size: 13 }
                        span { "{feedback}" }
                    }
                }
                if let Some(message) = error {
                    div { class: "error-text dock-error", role: "alert", "{message}" }
                }
                div { class: "dock-foot",
                    if in_control {
                        button {
                            class: "btn primary",
                            disabled: busy,
                            onclick: move |_| session.write().panel.hand_back(),
                            "Give control back"
                        }
                    } else {
                        button {
                            class: "btn primary",
                            disabled: !active || busy,
                            onclick: move |_| session.write().panel.take_over(),
                            "Take control"
                        }
                    }
                    button {
                        class: "btn ghost",
                        title: "Hide this panel. The bot keeps working.",
                        onclick: move |_| session.write().panel.hide(),
                        "Hide panel"
                    }
                    div { class: "menu-wrap dock-more",
                        button {
                            class: "icon-btn",
                            title: "More",
                            "aria-label": "More",
                            "aria-haspopup": "menu",
                            "aria-expanded": if more_open() { "true" } else { "false" },
                            onclick: move |_| more_open.set(!more_open()),
                            Icon { name: "dots", size: 16 }
                        }
                        div {
                            class: if more_open() { "menu top right open" } else { "menu top right" },
                            onkeydown: move |event: KeyboardEvent| {
                                if event.key() == Key::Escape {
                                    more_open.set(false);
                                }
                            },
                            button {
                                class: "menu-item danger",
                                disabled: !active,
                                onclick: move |_| {
                                    more_open.set(false);
                                    session.write().panel.close_browser();
                                },
                                "End browser session"
                            }
                        }
                    }
                }
            }
        }
    }
}
