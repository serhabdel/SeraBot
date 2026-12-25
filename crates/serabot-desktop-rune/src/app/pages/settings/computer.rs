//! Computer control (0.75.5, `docs/specs/deskdive-computer-control.md`): the
//! Settings card and the Start dialog. Every rule lives in
//! `serabot_desktop::computer`; this draws its snapshot and passes on the
//! person's own clicks, mirroring the Dioxus `ui_computer.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use rune::{Cx, El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, Select, SelectOption, SelectState};

use serabot_desktop::computer::control::MINUTES;
use serabot_desktop::computer::install::{ASSET_SIZE, VERSION};
use serabot_desktop::computer::{
    ControlMode, EndReason, InstallView, LiveState, LiveView, Notice, PhaseView, StartRequest,
};

use super::ui::{self, Tone};
use crate::app::App;

/// View state for the card and the Start dialog. Fields are `pub(crate)` so
/// scenes and tests can open the dialog; no test ever presses Start, Stop or
/// Install, which would touch the real DeskDive on this PC.
#[derive(Default)]
pub struct Forms {
    /// The Start dialog is open.
    pub(crate) start_open: bool,
    /// The bot chosen in the dialog; None picks the default (main, else first).
    pub(crate) bot: Option<String>,
    /// True for Control, false for View only.
    pub(crate) control: bool,
    /// Minutes chosen; 0 picks `MINUTES[0]`.
    pub(crate) minutes: u32,
    /// The bot picker's open state.
    pub(crate) bot_select: SelectState,
}

/// Called when the section opens: check the install state once.
pub fn load(app: &mut App) {
    app.session.computer.refresh_install();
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

fn notice_line(k: &Kit, notice: &Notice) -> El {
    text(notice.text.clone())
        .font(k.ty.ui)
        .color(if notice.error {
            k.c.danger.fg
        } else {
            k.c.success.fg
        })
        .wrap()
        .role(if notice.error { "alert" } else { "status" })
}

fn idle_line(k: &Kit, install: &InstallView) -> El {
    let size = format!("{:.1} MB", ASSET_SIZE as f64 / 1_000_000.0);
    let (line, error) = match install {
        InstallView::Unsupported => ("Computer control works on Windows PCs only.".to_owned(), false),
        InstallView::Checking => ("Checking whether DeskDive is installed.".to_owned(), false),
        InstallView::NotInstalled => (
            format!(
                "This uses DeskDive {VERSION}, a separate open source program. Install downloads {size} from GitHub, checks that it is the exact file SeraBot expects, and keeps it in SeraBot's own folder."
            ),
            false,
        ),
        InstallView::Downloading(percent) => {
            (format!("Downloading DeskDive. {percent}%"), false)
        }
        InstallView::Installed => (
            format!("DeskDive {VERSION} is installed. Nothing on this PC is shared until you press Start."),
            false,
        ),
        InstallView::Changed => (
            "DeskDive changed since SeraBot installed it, so it will not be started. Remove it, then install it again.".to_owned(),
            true,
        ),
        InstallView::Removing => ("Removing DeskDive.".to_owned(), false),
    };
    text(line)
        .font(k.ty.ui)
        .color(if error { k.c.danger.fg } else { k.c.text_muted })
        .wrap()
        .role(if error { "alert" } else { "status" })
}

fn live_details(k: &Kit, live: &LiveView) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(ui::body(k, state_line(live)))
        .child(ui::kv(k, "Bot", live.bot_label.clone()))
        .child(ui::kv(k, "Access", live.mode.label()))
        .child(ui::kv(k, "Time left", live.countdown()))
}

/// The card and the Start dialog. The snapshot is read straight from the
/// computer handle — a cheap read of shared state — and the section wakes
/// twice a second while it is open, so countdowns, install progress and
/// session ends arrive without a click.
pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> Vec<El> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    cx.wake_at_unix(now + 500);

    let snapshot = app.session.computer.snapshot();
    let idle = snapshot.phase == PhaseView::Idle;
    let (tone, label) = match (&snapshot.phase, &snapshot.install) {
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

    let mut body = Vec::new();
    if let Some(notice) = &snapshot.notice {
        body.push(notice_line(k, notice));
    }
    match &snapshot.phase {
        PhaseView::Live(live) => body.push(live_details(k, live)),
        PhaseView::Starting => body.push(ui::small(
            k,
            "Starting DeskDive. This can take a few seconds.",
        )),
        PhaseView::Stopping => body.push(ui::small(k, "Closing DeskDive.")),
        PhaseView::Idle => body.push(idle_line(k, &snapshot.install)),
    }
    if !snapshot.recent.is_empty() {
        let mut list = col().w_full().gap(4.0).child(ui::strong(k, "Last actions"));
        for action in snapshot.recent.iter().take(8) {
            list = list.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .items_start()
                    .child(
                        text(action.label.to_owned())
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .w(150.0),
                    )
                    .child(
                        text(format!("{}, {}", action.outcome, action.age()))
                            .font(k.ty.ui)
                            .color(if action.failed {
                                k.c.danger.fg
                            } else {
                                k.c.text_base
                            })
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            );
        }
        body.push(list);
        body.push(ui::small(
            k,
            "Only the kind of action is listed. The list is cleared when the app closes.",
        ));
    }

    let mut foot = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(row().grow(1.0).min_w(0.0).child(ui::small(
            k,
            "Press Esc twice at any time to stop DeskDive.",
        )));
    if !idle {
        foot = foot.child(
            Button::new("Stop")
                .variant(ButtonVariant::Danger)
                .disabled(snapshot.phase == PhaseView::Stopping)
                .on_press(|s: &mut App| s.session.computer.end(EndReason::User))
                .build(k)
                .key("computer-stop"),
        );
    } else if matches!(snapshot.install, InstallView::NotInstalled) {
        foot = foot.child(
            Button::new("Install")
                .variant(ButtonVariant::Submit)
                .on_press(|s: &mut App| s.session.computer.install())
                .build(k)
                .key("computer-install"),
        );
    } else if matches!(
        snapshot.install,
        InstallView::Installed | InstallView::Changed
    ) {
        foot = foot.child(ui::ghost(k, "Remove", |s: &mut App| {
            s.session.computer.uninstall();
        }));
        if snapshot.install == InstallView::Installed {
            foot = foot.child(
                Button::new("Start")
                    .variant(ButtonVariant::Submit)
                    .on_press(|s: &mut App| s.ui.settings.computer.start_open = true)
                    .build(k)
                    .key("computer-start"),
            );
        }
    }
    body.push(foot);

    start_dialog(app, k, layer, idle);

    vec![ui::card(
        k,
        "Computer control",
        "Let one bot see this PC, or use its mouse and keyboard, for a few minutes. Only you can start it, and only here.",
        vec![ui::chip(k, tone, label)],
        body,
    )]
}

/// The Start dialog: which bot, what it may do, for how long.
fn start_dialog(app: &App, k: &Kit, layer: &mut Vec<El>, idle: bool) {
    let forms = &app.ui.settings.computer;
    if !forms.start_open || !idle {
        return;
    }
    let bots: Vec<(String, String)> = app
        .session
        .state
        .listed_bots
        .iter()
        .filter(|bot| bot.enabled)
        .map(|bot| (bot.id.clone(), app.session.bot_display_name(&bot.id)))
        .collect();
    let chosen = forms
        .bot
        .clone()
        .filter(|id| bots.iter().any(|(bot, _)| bot == id))
        .or_else(|| {
            bots.iter()
                .find(|(id, _)| id.as_str() == "main")
                .or_else(|| bots.first())
                .map(|(id, _)| id.clone())
        });
    let label = chosen
        .as_deref()
        .and_then(|id| {
            bots.iter()
                .find(|(bot, _)| bot.as_str() == id)
                .map(|(_, name)| name.clone())
        })
        .unwrap_or_default();
    let mode = if forms.control {
        ControlMode::Control
    } else {
        ControlMode::View
    };
    let minutes = if forms.minutes == 0 {
        MINUTES[0]
    } else {
        forms.minutes
    };

    let mut body = col().w_full().gap(12.0);
    if bots.is_empty() {
        body = body.child(ui::small(
            k,
            "No bot is switched on. Switch one on under Bots, then come back.",
        ));
    } else {
        let options: Vec<SelectOption> = bots
            .iter()
            .map(|(id, name)| SelectOption::new(id.clone(), name.clone()))
            .collect();
        let mut over = Vec::new();
        let picker = Select::options("computer-bot", options)
            .current(chosen.as_deref())
            .label("Bot")
            .open_state(&forms.bot_select, |s: &mut App| {
                &mut s.ui.settings.computer.bot_select
            })
            .on_choose(|s: &mut App, id: &str, _: &mut Tx| {
                s.ui.settings.computer.bot = Some(id.to_owned());
            })
            .build(k, &mut over);
        body = body
            .child(ui::strong(k, "Bot"))
            .child(picker)
            .children(over);
    }
    body = body
        .child(ui::choices(
            k,
            "computer-mode",
            "What it may do",
            &["View only", "Control"],
            Some(if forms.control { 1 } else { 0 }),
            |s: &mut App, index, _: &mut Tx| s.ui.settings.computer.control = index == 1,
        ))
        .child(ui::small(
            k,
            if forms.control {
                "It can also click, type and press keys. SeraBot asks for your approval, and DeskDive may ask you to confirm on this PC."
            } else {
                "It can look at the screen. It cannot click or type."
            },
        ))
        .child(ui::choices(
            k,
            "computer-minutes",
            "For how long",
            &["5 minutes", "15 minutes", "30 minutes"],
            Some(MINUTES.iter().position(|m| *m == minutes).unwrap_or(0)),
            |s: &mut App, index, _: &mut Tx| {
                s.ui.settings.computer.minutes = MINUTES[index.min(MINUTES.len() - 1)];
            },
        ))
        .child(ui::small(
            k,
            format!(
                "While this is on, everything visible on your screen can be sent to your SeraBot server and to the AI provider {label} uses. Close anything private first: passwords, bank pages, other people's messages."
            ),
        ))
        .child(ui::small(
            k,
            "It pauses when you use the mouse or keyboard. It ends when the time is up, when you press Stop, or when you close SeraBot.",
        ));

    let request = chosen.map(|bot| StartRequest {
        bot,
        bot_label: label,
        mode,
        minutes,
    });
    let start = Button::new("Start")
        .variant(ButtonVariant::Submit)
        .disabled(request.is_none())
        .on_press(move |s: &mut App| {
            if let Some(request) = request.clone() {
                s.ui.settings.computer.start_open = false;
                s.session.computer.start(request);
            }
        })
        .build(k)
        .key("computer-start-confirm");
    let body = body.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(8.0)
            .child(ui::ghost(k, "Cancel", |s: &mut App| {
                s.ui.settings.computer.start_open = false;
            }))
            .child(start),
    );
    Dialog::new("computer-start", "Start computer control")
        .width(480.0)
        .open(true)
        .on_close(|s: &mut App| s.ui.settings.computer.start_open = false)
        .child(body)
        .build(k, layer);
}
