//! Computer control (0.75.5): the Settings card, the Start sheet and the slim
//! banner on every page. All logic is in `serabot_desktop::computer`; this
//! draws its snapshot and passes on the person's own clicks.

use dioxus::prelude::*;

use crate::ui::Icon;
use crate::ui_widgets::StatusChip;
use serabot_desktop::computer::control::MINUTES;
use serabot_desktop::computer::install::{ASSET_SIZE, VERSION};
use serabot_desktop::computer::{
    Computer, ControlMode, EndReason, InstallView, LiveState, LiveView, PhaseView, Snapshot,
    StartRequest,
};
use serabot_desktop::session::Session;
use serabot_desktop::theme::Tone;

/// The card's Start button. The sheet gives the focus back to it.
const START_BUTTON: &str = "computer-start";

/// The current snapshot, refreshed twice a second while the caller is shown.
/// The signal only changes when something the person can see changed.
fn use_snapshot(session: Signal<Session>) -> (Computer, Signal<Snapshot>) {
    let computer = use_hook(|| session.peek().computer.clone());
    let snapshot = {
        let computer = computer.clone();
        use_signal(move || computer.snapshot())
    };
    {
        let computer = computer.clone();
        use_future(move || {
            let computer = computer.clone();
            async move {
                loop {
                    #[cfg(windows)]
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    #[cfg(not(windows))]
                    std::future::pending::<()>().await;
                    refresh(&computer, snapshot);
                }
            }
        });
    }
    (computer, snapshot)
}

/// Show the result of a click at once instead of on the next look.
fn refresh(computer: &Computer, mut snapshot: Signal<Snapshot>) {
    let next = computer.snapshot();
    if *snapshot.peek() != next {
        snapshot.set(next);
    }
}

fn state_chip(live: &LiveView) -> (Tone, &'static str) {
    match live.state {
        LiveState::Ready => (Tone::Ok, "Live"),
        LiveState::Paused => (Tone::Warn, "Paused"),
        LiveState::Reviewing => (Tone::Warn, "Waiting for you"),
        LiveState::Stopped => (Tone::Muted, "Stopping"),
    }
}

/// What is happening, and what to do about it.
fn state_line(live: &LiveView) -> String {
    let bot = &live.bot_label;
    match (live.state, live.mode) {
        (LiveState::Ready, ControlMode::View) => format!("{bot} can see this PC."),
        (LiveState::Ready, ControlMode::Control) => format!("{bot} can see and use this PC."),
        (LiveState::Paused, _) => {
            "Paused because you used the mouse or keyboard. Resume in DeskDive's panel.".into()
        }
        (LiveState::Reviewing, _) => {
            "DeskDive is asking you to confirm an action. Answer on its card.".into()
        }
        (LiveState::Stopped, _) => "Stopping.".into(),
    }
}

/// Slim banner across every page while a session is live.
#[component]
pub fn ComputerBanner(session: Signal<Session>) -> Element {
    let (computer, snapshot) = use_snapshot(session);
    let PhaseView::Live(live) = snapshot.read().phase.clone() else {
        return rsx! {};
    };
    let tone = if live.state == LiveState::Ready {
        "banner info"
    } else {
        "banner warn"
    };
    let line = state_line(&live);
    let left = live.countdown();
    rsx! {
        div { class: "{tone}", role: "region", "aria-label": "Computer control",
            span { class: "pill-dot live", "aria-hidden": "true" }
            span { class: "grow", role: "status", "{line}" }
            span { class: "computer-countdown", role: "timer", "{left} left" }
            button {
                class: "btn danger sm",
                r#type: "button",
                "aria-label": "Stop computer control",
                onclick: move |_| {
                    computer.end(EndReason::User);
                    refresh(&computer, snapshot);
                },
                Icon { name: "stop", size: 14 }
                "Stop"
            }
        }
    }
}

/// Settings › Computer control.
#[component]
pub fn ComputerCard(session: Signal<Session>) -> Element {
    let (computer, snapshot) = use_snapshot(session);
    let mut sheet = use_signal(|| false);
    {
        let computer = computer.clone();
        use_hook(move || computer.refresh_install());
    }
    let Snapshot {
        install,
        phase,
        notice,
        recent,
    } = snapshot();
    let idle = phase == PhaseView::Idle;
    let (tone, label) = match (&phase, &install) {
        (PhaseView::Live(live), _) => state_chip(live),
        (PhaseView::Starting, _) => (Tone::Muted, "Starting"),
        (PhaseView::Stopping, _) => (Tone::Muted, "Stopping"),
        (PhaseView::Idle, InstallView::Unsupported) => (Tone::Muted, "Windows only"),
        (PhaseView::Idle, InstallView::Checking) => (Tone::Muted, "Checking"),
        (PhaseView::Idle, InstallView::NotInstalled) => (Tone::Muted, "Not installed"),
        (PhaseView::Idle, InstallView::Downloading(_)) => (Tone::Muted, "Installing"),
        (PhaseView::Idle, InstallView::Installed) => (Tone::Muted, "Off"),
        (PhaseView::Idle, InstallView::Changed) => (Tone::Danger, "Needs reinstall"),
        (PhaseView::Idle, InstallView::Removing) => (Tone::Muted, "Removing"),
    };
    let size = format!("{:.1} MB", ASSET_SIZE as f64 / 1_000_000.0);
    let on_install = {
        let computer = computer.clone();
        move |_| {
            computer.install();
            refresh(&computer, snapshot);
        }
    };
    let on_remove = {
        let computer = computer.clone();
        move |_| {
            computer.uninstall();
            refresh(&computer, snapshot);
        }
    };
    let on_stop = {
        let computer = computer.clone();
        move |_| {
            computer.end(EndReason::User);
            refresh(&computer, snapshot);
        }
    };
    rsx! {
        div { class: "card",
            div { class: "settings-card-head",
                div { class: "settings-card-head-copy",
                    h3 { class: "card-title", "Computer control" }
                    p { class: "settings-card-desc",
                        "Let one bot see this PC, or use its mouse and keyboard, for a few minutes. Only you can start it, and only here."
                    }
                }
                div { class: "settings-card-head-actions",
                    StatusChip { tone, text: label.to_string() }
                }
            }
            if let Some(notice) = notice {
                p {
                    class: if notice.error { "settings-error-inline" } else { "settings-notice-ok" },
                    role: if notice.error { "alert" } else { "status" },
                    "{notice.text}"
                }
            }
            match phase {
                PhaseView::Live(live) => rsx! {
                    LiveDetails { live }
                },
                PhaseView::Starting => rsx! {
                    p { class: "hint", role: "status", "Starting DeskDive. This can take a few seconds." }
                },
                PhaseView::Stopping => rsx! {
                    p { class: "hint", role: "status", "Closing DeskDive." }
                },
                PhaseView::Idle => match install {
                    InstallView::Unsupported => rsx! {
                        p { class: "hint", "Computer control works on Windows PCs only." }
                    },
                    InstallView::Checking => rsx! {
                        p { class: "hint", role: "status", "Checking whether DeskDive is installed." }
                    },
                    InstallView::NotInstalled => rsx! {
                        p { class: "hint",
                            "This uses DeskDive {VERSION}, a separate open source program. Install downloads {size} from GitHub, checks that it is the exact file SeraBot expects, and keeps it in SeraBot's own folder."
                        }
                    },
                    InstallView::Downloading(percent) => rsx! {
                        p { class: "hint", role: "status", "Downloading DeskDive." }
                        progress {
                            class: "computer-progress",
                            max: "100",
                            value: "{percent}",
                            "aria-label": "Download progress",
                            "{percent}%"
                        }
                    },
                    InstallView::Installed => rsx! {
                        p { class: "hint",
                            "DeskDive {VERSION} is installed. Nothing on this PC is shared until you press Start."
                        }
                    },
                    InstallView::Changed => rsx! {
                        p { class: "settings-error-inline", role: "alert",
                            "DeskDive changed since SeraBot installed it, so it will not be started. Remove it, then install it again."
                        }
                    },
                    InstallView::Removing => rsx! {
                        p { class: "hint", role: "status", "Removing DeskDive." }
                    },
                },
            }
            if !recent.is_empty() {
                div { class: "field",
                    span { class: "field-label", "Last actions" }
                    ul { class: "settings-kv-list computer-recent",
                        for action in recent {
                            li { key: "{action.id}", class: "kv-row",
                                span { class: "kv-key", "{action.label}" }
                                span { class: if action.failed { "kv-val error-text" } else { "kv-val" },
                                    "{action.outcome}, {action.age()}"
                                }
                            }
                        }
                    }
                    p { class: "tiny muted", "Only the kind of action is listed. The list is cleared when the app closes." }
                }
            }
            div { class: "settings-card-foot",
                p { class: "tiny muted", "Press Esc twice at any time to stop DeskDive." }
                div { class: "settings-card-foot-actions",
                    if !idle {
                        button {
                            class: "btn danger sm",
                            r#type: "button",
                            disabled: snapshot.read().phase == PhaseView::Stopping,
                            onclick: on_stop,
                            Icon { name: "stop", size: 14 }
                            "Stop"
                        }
                    } else if matches!(snapshot.read().install, InstallView::NotInstalled) {
                        button {
                            class: "btn primary sm",
                            r#type: "button",
                            onclick: on_install,
                            Icon { name: "download", size: 14 }
                            "Install"
                        }
                    } else if matches!(snapshot.read().install, InstallView::Installed | InstallView::Changed) {
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            onclick: on_remove,
                            Icon { name: "trash", size: 14 }
                            "Remove"
                        }
                        if snapshot.read().install == InstallView::Installed {
                            button {
                                id: START_BUTTON,
                                class: "btn primary sm",
                                r#type: "button",
                                "aria-haspopup": "dialog",
                                onclick: move |_| sheet.set(true),
                                "Start"
                            }
                        }
                    }
                }
            }
        }
        if sheet() && idle {
            StartSheet {
                session,
                on_close: move |()| {
                    sheet.set(false);
                    let _ = dioxus::document::eval(&format!(
                        "document.getElementById('{START_BUTTON}')?.focus();"
                    ));
                },
                on_start: move |request: StartRequest| {
                    sheet.set(false);
                    computer.start(request);
                    refresh(&computer, snapshot);
                },
            }
        }
    }
}

#[component]
fn LiveDetails(live: LiveView) -> Element {
    let line = state_line(&live);
    let left = live.countdown();
    rsx! {
        p { class: "hint", "{line}" }
        div { class: "settings-kv-list",
            div { class: "kv-row",
                span { class: "kv-key", "Bot" }
                span { class: "kv-val", "{live.bot_label}" }
            }
            div { class: "kv-row",
                span { class: "kv-key", "Access" }
                span { class: "kv-val", {live.mode.label()} }
            }
            div { class: "kv-row",
                span { class: "kv-key", "Time left" }
                span { class: "kv-val computer-countdown", role: "timer", "{left}" }
            }
        }
    }
}

#[component]
fn StartSheet(
    session: Signal<Session>,
    on_close: EventHandler<()>,
    on_start: EventHandler<StartRequest>,
) -> Element {
    let bots: Vec<(String, String)> = {
        let s = session.read();
        s.state
            .listed_bots
            .iter()
            .filter(|bot| bot.enabled)
            .map(|bot| (bot.id.clone(), s.bot_display_name(&bot.id)))
            .collect()
    };
    // Main is the bot that has the computer tools by default.
    let mut chosen = use_signal(|| Option::<String>::None);
    let bot = chosen()
        .filter(|id| bots.iter().any(|(bot, _)| bot == id))
        .or_else(|| {
            bots.iter()
                .find(|(id, _)| id == "main")
                .or_else(|| bots.first())
                .map(|(id, _)| id.clone())
        });
    let label = bots
        .iter()
        .find(|(id, _)| Some(id) == bot.as_ref())
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    let mut mode = use_signal(|| ControlMode::View);
    let mut minutes = use_signal(|| MINUTES[0]);
    let request = bot.clone().map(|bot| StartRequest {
        bot,
        bot_label: label.clone(),
        mode: mode(),
        minutes: minutes(),
    });
    rsx! {
        div { class: "scrim open", onclick: move |_| on_close.call(()) }
        div {
            class: "sheet open",
            role: "dialog",
            "aria-modal": "true",
            "aria-labelledby": "computer-sheet-title",
            tabindex: "-1",
            onmounted: move |event: MountedEvent| async move {
                let _ = event.set_focus(true).await;
            },
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    on_close.call(());
                }
            },
            div { class: "sheet-head",
                h2 { id: "computer-sheet-title", class: "sheet-title", "Start computer control" }
                button {
                    class: "icon-btn escape-close",
                    r#type: "button",
                    title: "Close",
                    "aria-label": "Close",
                    onclick: move |_| on_close.call(()),
                    Icon { name: "x", size: 16 }
                }
            }
            div { class: "sheet-body",
                if bots.is_empty() {
                    p { class: "settings-error-inline", role: "alert",
                        "No bot is switched on. Switch one on under Bots, then come back."
                    }
                } else {
                    label { class: "field",
                        span { class: "field-label", "Bot" }
                        select {
                            class: "select",
                            value: bot.clone().unwrap_or_default(),
                            onchange: move |event| chosen.set(Some(event.value())),
                            for (id, name) in bots.clone() {
                                option {
                                    key: "{id}",
                                    value: "{id}",
                                    selected: Some(&id) == bot.as_ref(),
                                    "{name}"
                                }
                            }
                        }
                    }
                }
                div { class: "field",
                    span { class: "field-label", id: "computer-mode-label", "What it may do" }
                    div { class: "seg", role: "group", "aria-labelledby": "computer-mode-label",
                        for option in [ControlMode::View, ControlMode::Control] {
                            button {
                                key: "{option.as_str()}",
                                class: if mode() == option { "seg-btn active" } else { "seg-btn" },
                                r#type: "button",
                                "aria-pressed": if mode() == option { "true" } else { "false" },
                                onclick: move |_| mode.set(option),
                                {option.label()}
                            }
                        }
                    }
                    p { class: "tiny muted",
                        if mode() == ControlMode::View {
                            "It can look at the screen. It cannot click or type."
                        } else {
                            "It can also click, type and press keys. SeraBot asks for your approval, and DeskDive may ask you to confirm on this PC."
                        }
                    }
                }
                div { class: "field",
                    span { class: "field-label", id: "computer-minutes-label", "For how long" }
                    div { class: "seg", role: "group", "aria-labelledby": "computer-minutes-label",
                        for option in MINUTES {
                            button {
                                key: "{option}",
                                class: if minutes() == option { "seg-btn active" } else { "seg-btn" },
                                r#type: "button",
                                "aria-pressed": if minutes() == option { "true" } else { "false" },
                                onclick: move |_| minutes.set(option),
                                "{option} minutes"
                            }
                        }
                    }
                }
                div { class: "banner warn computer-consent", role: "note",
                    Icon { name: "eye", size: 16 }
                    span { class: "grow",
                        "While this is on, everything visible on your screen can be sent to your SeraBot server and to the AI provider {label} uses. Close anything private first: passwords, bank pages, other people's messages."
                    }
                }
                p { class: "tiny muted",
                    "It pauses when you use the mouse or keyboard. It ends when the time is up, when you press Stop, or when you close SeraBot."
                }
            }
            div { class: "sheet-foot",
                button {
                    class: "btn ghost",
                    r#type: "button",
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    r#type: "button",
                    disabled: request.is_none(),
                    onclick: move |_| {
                        if let Some(request) = request.clone() {
                            on_start.call(request);
                        }
                    },
                    "Start"
                }
            }
        }
    }
}
