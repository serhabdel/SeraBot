//! The Rune interface. `App` is the window state: the copied `Session`, which
//! owns all data and network work, and the view-only state of each page.

pub mod avatars;
pub mod icons;
pub mod pages;
pub mod shell;
pub mod theme;
pub mod widgets;

use rune::{Cx, El, KeyEvent, Tx};
use serabot_desktop::session::{Session, Theme};
use std::sync::atomic::Ordering;

/// A named state for headless snapshots: `--scene <name>`.
pub type Scene = (&'static str, fn(&mut App));

pub struct App {
    pub session: Session,
    pub ui: pages::Pages,
    pub shell: shell::State,
    /// Seconds since start when `Session::tick` last ran.
    last_tick: f64,
    fingerprint: u64,
}

impl App {
    pub fn live() -> Self {
        Self::with(Session::new())
    }

    /// No network, no saved sign-in: scenes and tests start here.
    pub fn offline() -> Self {
        Self::with(Session::offline())
    }

    fn with(session: Session) -> Self {
        Self {
            session,
            ui: pages::Pages::default(),
            shell: shell::State::default(),
            last_tick: 0.0,
            fingerprint: 0,
        }
    }

    pub fn dark(&self, system_dark: bool) -> bool {
        match self.session.theme {
            Theme::Dark => true,
            Theme::Light => false,
            Theme::System => system_dark,
        }
    }
}

/// How often the session is checked while nothing wakes the window.
const IDLE_TICK_SECS: f64 = 0.12;

/// Runs the session's pending work. True only when something visible changed,
/// so a resting window draws nothing.
pub fn poll(app: &mut App, now: f64, tx: &mut Tx) -> bool {
    // Before the view builds, the composer's editor takes over the session
    // text whenever it changed elsewhere (a sent message, a restored draft, a
    // picked suggestion, another page filling the box).
    pages::chat::sync_composer_draft(app);
    pages::chat::sync_rules_draft(app);
    let woken = app.session.ui_wake.swap(false, Ordering::AcqRel);
    let due = now - app.last_tick >= IDLE_TICK_SECS;
    let mut changed = pages::chat::sync_recording(app);
    changed |= pages::connect::poll_import(app);
    if (woken || due) && app.session.has_tick_work() {
        app.session.tick();
        if app.session.toast.is_some() {
            app.session.flush_legacy_toast();
        }
        let next = app.session.ui_fingerprint();
        changed = next != app.fingerprint;
        app.fingerprint = next;
    }
    if woken || due {
        app.last_tick = now;
    }
    changed |= shell::expire_toasts(app, now);
    tx.wake_after(std::time::Duration::from_secs_f64(IDLE_TICK_SECS));
    changed
}

pub fn view(app: &App, cx: &mut Cx<App>) -> El {
    let k = theme::kit(app.dark(cx.system_dark()));
    let mut layer = Vec::new();
    let body = if app.session.state.connected || app.session.restarting {
        shell::view(app, &k, cx, &mut layer)
    } else {
        pages::connect::view(app, &k, cx, &mut layer)
    };
    shell::toasts(app, &k, &mut layer);
    rune_kit::root(body, layer)
}

pub fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    shell::on_key(app, event, tx)
}
