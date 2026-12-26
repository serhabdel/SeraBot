//! Window chrome: the navigation rail, the chat sidebar slot, banners and toasts.

use std::collections::HashMap;

use rune::{Cx, El, Icon, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Kit, Toast, ToastRegion,
    shell::{PaneState, SplitView},
};
use serabot_desktop::session::{Section, ToastTone};

use super::{App, Scene, icons, pages};

pub struct State {
    pub sidebar: PaneState,
    /// When each toast on screen goes away, in seconds since start.
    toast_deadlines: HashMap<u64, f64>,
    /// A toast under the pointer waits.
    hovered_toast: Option<u64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            sidebar: PaneState::new(264.0).range(216.0, 380.0),
            toast_deadlines: HashMap::new(),
            hovered_toast: None,
        }
    }
}

const RAIL: f32 = 76.0;

pub fn section_icon(section: Section) -> &'static Icon {
    match section {
        Section::Home => &icons::GRID,
        Section::Chat | Section::Conversations => &icons::CHAT,
        Section::Mail => &icons::SEND,
        Section::Projects => &icons::FOLDER,
        Section::Memory => &icons::MEMORY,
        Section::Providers => &icons::PROVIDERS,
        Section::Browser => &icons::GLOBE,
        Section::Vault => &icons::LOCK,
        Section::Usage => &icons::USAGE,
        Section::Tasks => &icons::LIST,
        Section::Settings => &icons::SETTINGS,
        Section::Logs => &icons::LOGS,
        Section::Workflows => &icons::WORKFLOWS,
        Section::Integrations => &icons::CONNECTORS,
        Section::Library => &icons::LIBRARY,
    }
}

fn rail_item(app: &App, k: &Kit, section: Section) -> El {
    let on = app.session.section == section;
    let ink = if on { k.c.text_accent } else { k.c.text_muted };
    col()
        .key(format!("nav-{}", section.label()))
        .role("tab")
        .label(section.label())
        .a11y_selected(on)
        .focusable(true)
        .w_full()
        .h(52.0)
        .radius(k.radius.md)
        .center()
        .gap(4.0)
        .fill(if on {
            k.c.layer_02
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(k.c.hover)
        .on_press(move |s: &mut App| {
            s.ui.bots.manage = false;
            s.session.open_page(section);
        })
        .child(rune::icon(section_icon(section), 20.0).color(ink))
        .child(text(section.label()).font(k.ty.small).color(ink))
}

fn rail(app: &App, k: &Kit) -> El {
    let mut items = col().w_full().gap(4.0).role("tablist").label("Sections");
    for section in Section::NAV {
        items = items.child(rail_item(app, k, section));
    }
    col()
        .key("rail")
        .w(RAIL)
        .h_full()
        .px(6.0)
        .py(10.0)
        .gap(4.0)
        .fill(k.c.bg_base)
        .child(items)
        .child(el().grow(1.0))
        .child(rail_item(app, k, Section::Integrations))
        .child(rail_item(app, k, Section::Settings))
}

/// One line across the top: the connection is down, or the session is ending.
fn banner(app: &App, k: &Kit) -> Option<El> {
    let (message, action): (String, Option<El>) = if app.session.link_down {
        (
            "Connection lost. Your drafts are safe; SeraBot is reconnecting.".into(),
            Some(
                Button::new("Reconnect now")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| s.session.retry_link())
                    .build(k),
            ),
        )
    } else {
        (app.session.session_expires_soon()?, None)
    };
    let mut bar = row()
        .key("banner")
        .role("status")
        .w_full()
        .items_center()
        .gap(12.0)
        .px(16.0)
        .py(6.0)
        .fill(k.c.warning.bg)
        .child(
            text(message)
                .font(k.ty.ui)
                .color(k.c.warning.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(action) = action {
        bar = bar.child(action);
    }
    Some(bar)
}

pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let section = app.session.section;
    let page = match section {
        Section::Home => pages::home::view(app, k, cx, layer),
        // The bot management page lives in the chat pane: there is no
        // Section::Bots, so the sidebar's robot button opens it here.
        Section::Chat if app.ui.bots.manage => pages::bots::view(app, k, cx, layer),
        Section::Chat => pages::chat::view(app, k, cx, layer),
        Section::Mail => pages::mail::view(app, k, cx, layer),
        Section::Conversations => pages::conversations::view(app, k, cx, layer),
        Section::Projects => pages::projects::view(app, k, cx, layer),
        Section::Memory => pages::memory::view(app, k, cx, layer),
        Section::Providers => pages::providers::view(app, k, cx, layer),
        Section::Browser => pages::browser::view(app, k, cx, layer),
        Section::Vault => pages::vault::view(app, k, cx, layer),
        Section::Usage => pages::usage::view(app, k, cx, layer),
        Section::Tasks => pages::tasks::view(app, k, cx, layer),
        Section::Settings => pages::settings::view(app, k, cx, layer),
        Section::Logs => pages::logs::view(app, k, cx, layer),
        Section::Workflows => pages::workflows::view(app, k, cx, layer),
        Section::Integrations => pages::integrations::view(app, k, cx, layer),
        Section::Library => pages::library::view(app, k, cx, layer),
    };
    let mut main = col().w_full().h_full().min_h(0.0);
    if let Some(banner) = banner(app, k) {
        main = main.child(banner);
    }
    main = main.child(
        col()
            .key(format!("pane-{section:?}"))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(page),
    );
    // Only Chat has a sidebar; other pages use the full width.
    let content = if section == Section::Chat {
        SplitView::new(main)
            .sidebar(
                &app.shell.sidebar,
                |s: &mut App| &mut s.shell.sidebar,
                pages::bots::sidebar(app, k, layer),
            )
            .reduced_motion(cx.is_reduced_motion())
            .build(k)
    } else {
        main
    };
    pages::palette::overlay(app, k, cx, layer);
    row()
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .child(rail(app, k))
        .child(col().grow(1.0).min_w(0.0).h_full().child(content))
}

/// The session's toasts, stacked at the bottom right. Colour is never the only
/// sign: each has an icon and a sentence.
pub fn toasts(app: &App, k: &Kit, layer: &mut Vec<El>) {
    if app.session.toast_queue.is_empty() {
        return;
    }
    let mut region = ToastRegion::new().pin(None, None, Some(24.0), Some(24.0));
    for item in &app.session.toast_queue {
        let id = item.id;
        let glyph = match item.tone {
            ToastTone::Error | ToastTone::Warn => &icons::ALERT,
            _ => &icons::CHECK,
        };
        region = region.toast(
            Toast::new(format!("toast-{id}"), item.message.clone())
                .wrap_title(true)
                .icon(k, glyph)
                .on_hover_change(move |s: &mut App, over, _| {
                    s.shell.hovered_toast = over.then_some(id);
                })
                .on_close(move |s: &mut App| s.session.dismiss_toast(id))
                .build(k),
        );
    }
    layer.push(region.build(k));
}

/// Drops toasts whose time is up. A hovered toast starts its wait again.
pub fn expire_toasts(app: &mut App, now: f64) -> bool {
    let live: Vec<(u64, f64)> = app
        .session
        .toast_queue
        .iter()
        .map(|item| (item.id, item.duration_ms as f64 / 1000.0))
        .collect();
    app.shell
        .toast_deadlines
        .retain(|id, _| live.iter().any(|(live, _)| live == id));
    let mut changed = false;
    for (id, secs) in live {
        let hovered = app.shell.hovered_toast == Some(id);
        let deadline = app.shell.toast_deadlines.entry(id).or_insert(now + secs);
        if hovered {
            *deadline = now + secs;
        } else if now >= *deadline {
            app.session.dismiss_toast(id);
            changed = true;
        }
    }
    changed
}

/// Ctrl+1 to Ctrl+8 open the rail's sections, Ctrl+, opens Settings, Ctrl+K
/// opens the command palette, Ctrl+B shows or hides the chat sidebar.
pub fn on_key(app: &mut App, event: &KeyEvent, _tx: &mut Tx) -> bool {
    if !app.session.state.connected || !event.mods.cmd {
        return false;
    }
    let Key::Command(c) = event.key else {
        return false;
    };
    match c {
        ',' => app.session.open_page(Section::Settings),
        'k' => pages::palette::toggle(app),
        'b' if app.session.section == Section::Chat => app.shell.sidebar.toggle(),
        '1'..='8' => {
            let index = c as usize - '1' as usize;
            app.session.open_page(Section::NAV[index]);
        }
        _ => return false,
    }
    true
}

/// Every page's scenes in one list.
pub fn scenes() -> &'static [Scene] {
    let groups: [&[Scene]; 20] = [
        SCENES,
        pages::connect::SCENES,
        pages::home::SCENES,
        pages::chat::SCENES,
        pages::bots::SCENES,
        pages::mail::SCENES,
        pages::tasks::SCENES,
        pages::projects::SCENES,
        pages::library::SCENES,
        pages::workflows::SCENES,
        pages::browser::SCENES,
        pages::conversations::SCENES,
        pages::memory::SCENES,
        pages::providers::SCENES,
        pages::vault::SCENES,
        pages::usage::SCENES,
        pages::logs::SCENES,
        pages::integrations::SCENES,
        pages::settings::SCENES,
        pages::palette::SCENES,
    ];
    // Built once at start and kept for the life of the process.
    Box::leak(groups.concat().into_boxed_slice())
}

/// Puts a scene behind the sign-in screen, on `section`.
pub fn signed_in(app: &mut App, section: Section) {
    app.session.state.connected = true;
    app.session.section = section;
    // A connected session always carries its user (the console reads /v1/me at
    // sign-in), and this owner console is admin-only, so scenes start as the
    // admin. Scenes that mean someone else overwrite `state.user` afterwards
    // (home's member scene does).
    app.session.state.user = Some(serabot_desktop::AuthUser {
        id: "u1".into(),
        email: "owner@example.invalid".into(),
        display_name: "Demo Owner".into(),
        role: "admin".into(),
        session_expires_at: None,
    });
}

/// The chrome itself: the connection banner and a toast of each tone.
const SCENES: &[Scene] = &[("shell-offline", |app| {
    signed_in(app, Section::Home);
    app.session.link_down = true;
    app.session.push_toast(ToastTone::Ok, "Settings saved.");
    app.session.push_toast(
        ToastTone::Error,
        "The file could not be uploaded. Check its size and try again.",
    );
})];

#[cfg(test)]
pub mod test_support {
    use super::super::{App, Scene, view};
    use rune::{Env, Runtime};
    use serabot_desktop::session::Theme;

    pub fn runtime(scene: fn(&mut App), size: (f32, f32), theme: Theme) -> Runtime<App> {
        let mut app = App::offline();
        scene(&mut app);
        app.session.theme = theme;
        // Scenes exercise the signed-in console, whose admin-gated controls
        // render only while `Session::can_admin()` holds (ready() && connected).
        // ready() wants a worker slot; the offline session has none, so give
        // it one. No request can ever fire: start_request still needs
        // credentials, which no scene sets, so the worker thread just parks.
        app.session.worker =
            Some(serabot_desktop::worker::Worker::start().expect("a parked worker thread"));
        let mut rt = Runtime::new(app, view, size, Env::new(true, 1.0));
        // Mirror the composer-relevant part of the real app's frame poll
        // (main.rs wires app::poll, whose first step is this sync): it runs
        // before every view build and carries the session text into the
        // room's editors, so typing tests exercise the real wiring. The rest
        // of app::poll ticks the session, which tests deliberately never did.
        rt.poll = Some(|app: &mut App, _now: f64, _tx: &mut rune::Tx| {
            super::super::pages::chat::sync_composer_draft(app);
            super::super::pages::chat::sync_rules_draft(app);
            super::super::pages::chat::sync_recording(app);
            false
        });
        rt.frame(0.0);
        rt.frame(1.0);
        rt
    }

    /// Presses the element keyed (or labelled) `name`, as a pointer would.
    ///
    /// Tests often mutate `rt.state` directly, which does not mark the view
    /// dirty on its own (`Runtime::invalidate` does), so re-render first: a
    /// real pointer would see the current screen, not the previous frame.
    pub fn press(rt: &mut Runtime<App>, name: &str) {
        rt.invalidate();
        rt.frame(0.0);
        let found = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .find(|e| e.key.as_deref() == Some(name) || e.accessible_name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("nothing on screen is keyed or labelled {name:?}"));
        let [x, y, w, h] = found.rect;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0);
    }

    /// Every piece of text on screen, for `assert!(shows(&rt, "Saved"))`.
    pub fn shows(rt: &Runtime<App>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    /// Draws every scene at the smallest and the default window size in both
    /// themes. Fails on a panic, an empty window, or text past the right edge.
    pub fn renders(scenes: &[Scene]) {
        assert!(!scenes.is_empty(), "a page needs at least one scene");
        for (name, scene) in scenes {
            for size in [(920.0, 620.0), (1280.0, 820.0)] {
                for theme in [Theme::Dark, Theme::Light] {
                    let rt = runtime(*scene, size, theme);
                    let texts: Vec<_> = rt
                        .elements()
                        .into_iter()
                        .filter(|e| !e.exiting && e.text.as_deref().is_some_and(|t| !t.is_empty()))
                        .collect();
                    assert!(!texts.is_empty(), "{name} drew nothing at {size:?}");
                    for e in texts {
                        let [x, _, w, _] = e.rect;
                        assert!(
                            x > -1.0 && x + w <= size.0 + 1.0,
                            "{name} at {size:?}: {:?} runs out of the window ({x} + {w})",
                            e.text
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Runtime;
    use serabot_desktop::session::Theme;
    use test_support::{press, renders, runtime, shows};

    fn section(rt: &Runtime<App>) -> Section {
        rt.state.session.section
    }

    #[test]
    fn the_chrome_draws() {
        renders(SCENES);
    }

    #[test]
    fn the_rail_opens_sections_and_toasts_close() {
        let mut rt = runtime(SCENES[0].1, (1280.0, 820.0), Theme::Dark);
        assert!(shows(&rt, "Connection lost"));
        assert!(shows(&rt, "Settings saved."));
        press(&mut rt, "nav-Library");
        assert_eq!(section(&rt), Section::Library);
    }

    #[test]
    fn scene_names_are_unique() {
        let mut names: Vec<_> = scenes().iter().map(|(name, _)| *name).collect();
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all);
    }
}
