//! Bots: the chat sidebar, the management view, and the dialogs that create
//! and edit a bot.

mod dialogs;
mod form;
mod sidebar;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::{Cx, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Select, SelectOption, SelectState};
use serabot_desktop::bot_health_view::{self, BotHealthReport};
use serabot_desktop::session::Section;

use crate::app::{App, Scene, shell, widgets};

pub use dialogs::{open_new_bot, open_new_chat, open_new_group};
pub use sidebar::sidebar;

/// A small background read for data `Session` does not carry. The thread
/// writes the answer into the slot; the view asks to be rebuilt while it waits.
pub(super) struct Fetch<T> {
    pub(super) key: String,
    slot: Arc<Mutex<Option<Result<T, String>>>>,
    started: bool,
}

impl<T> Default for Fetch<T> {
    fn default() -> Self {
        Self {
            key: String::new(),
            slot: Arc::default(),
            started: false,
        }
    }
}

impl<T: Clone + Send + 'static> Fetch<T> {
    pub(super) fn start(
        &mut self,
        key: impl Into<String>,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) {
        self.key = key.into();
        self.started = true;
        // A fresh slot: an older thread's answer lands nowhere.
        self.slot = Arc::default();
        let slot = self.slot.clone();
        std::thread::spawn(move || {
            let answer = work();
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(answer);
            }
        });
    }

    pub(super) fn set(&mut self, key: impl Into<String>, value: Result<T, String>) {
        self.key = key.into();
        self.started = true;
        self.slot = Arc::new(Mutex::new(Some(value)));
    }

    pub(super) fn result(&self) -> Option<Result<T, String>> {
        self.slot.lock().ok().and_then(|slot| slot.clone())
    }

    pub(super) fn pending(&self) -> bool {
        self.started && self.result().is_none()
    }

    /// Keeps the window drawing until the answer is in.
    pub(super) fn keep_awake(&self, cx: &mut Cx<App>) {
        if self.pending() {
            cx.wake_at_wall_time(SystemTime::now() + Duration::from_millis(200));
        }
    }
}

/// A collection and whether this bot may search it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CollectionRow {
    id: String,
    name: String,
    assigned: bool,
    strict: bool,
}

#[derive(Default)]
pub struct State {
    search: TextEdit,
    /// The management page is open in the chat pane (there is no
    /// `Section::Bots`, so the shell shows it over the Chat section).
    pub manage: bool,
    /// Key of the row whose menu is open ("new" for the New menu).
    menu: Option<String>,
    collapsed: BTreeSet<String>,
    rename: Option<(String, TextEdit)>,
    /// A chat archived from the sidebar that can still be brought back.
    undo: Option<String>,
    dialog: Option<dialogs::Dialogs>,
    selects: BTreeMap<String, SelectState>,
    form: form::Edits,
    collections: Fetch<Vec<CollectionRow>>,
    health: Fetch<BotHealthReport>,
}

/// A select whose open state lives in [`State::selects`] under `key`.
/// `options` are `(id, label)` pairs.
#[allow(clippy::too_many_arguments)]
pub(super) fn picker(
    app: &App,
    k: &Kit,
    key: &str,
    label: &str,
    options: Vec<(String, String)>,
    current: &str,
    disabled: bool,
    on_choose: impl Fn(&mut App, &str) + 'static,
    over: &mut Vec<El>,
) -> El {
    let fallback = SelectState::default();
    let open = app.ui.bots.selects.get(key).unwrap_or(&fallback);
    let owned = key.to_owned();
    let options = options
        .into_iter()
        .map(|(id, label)| SelectOption::new(id, label));
    let on_choose = std::rc::Rc::new(on_choose);
    let select = Select::options(key.to_owned(), options)
        .current(Some(current))
        .open_state(
            open,
            access(move |s: &mut App| s.ui.bots.selects.entry(owned.clone()).or_default()),
        )
        .on_choose(move |s: &mut App, id: &str, _: &mut Tx| (*on_choose)(s, id))
        .disabled(disabled)
        .build(k, over);
    col()
        .w_full()
        .gap(4.0)
        .child(
            text(label.to_owned())
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(select)
}

fn access<F>(f: F) -> F
where
    F: for<'a> Fn(&'a mut App) -> &'a mut SelectState,
{
    f
}

pub(super) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Today as `YYYY-MM-DD` (UTC).
pub(super) fn today() -> String {
    civil_from_days((now_secs() / 86_400) as i64)
}

/// Howard Hinnant's civil-from-days.
fn civil_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Open one bot's settings and start the reads `Session` does not do.
pub(super) fn open_settings(app: &mut App, id: String) {
    app.session.open_bot_settings(id.clone());
    app.ui.bots.form = form::Edits::default();
    form::load_extras(app, &id);
}

fn load_health(app: &mut App) {
    let Some(credentials) = app.session.credentials.clone() else {
        return;
    };
    app.ui
        .bots
        .health
        .start("7", move || bot_health_view::fetch(&credentials, 7));
}

/// Bot dialogs. Drawn over whichever section is open, because settings and
/// "new bot" can be asked for from anywhere.
pub fn overlays(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) {
    app.ui.bots.collections.keep_awake(cx);
    app.ui.bots.health.keep_awake(cx);
    form::settings_dialog(app, k, layer);
    dialogs::draw(app, k, layer);
}

/// The bot management view: list, create, edit, health and library. Shown in
/// the chat pane while `State::manage` holds (there is no `Section::Bots`);
/// the sidebar's robot button opens it and "Back to chats" closes it.
pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    app.ui.bots.health.keep_awake(cx);
    let session = &app.session;
    let actions = row()
        .gap(8.0)
        .child(
            Button::new("Back to chats")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.bots.manage = false)
                .build(k)
                .key("manage-back"),
        )
        .child(
            Button::new("Meet your team")
                .variant(ButtonVariant::Neutral)
                .on_press(dialogs::open_team)
                .build(k),
        )
        .child(
            Button::new("New bot")
                .variant(ButtonVariant::Submit)
                .on_press(open_new_bot)
                .build(k),
        );
    let health = app.ui.bots.health.result();
    let mut list = col().w_full().on_mount(|s: &mut App, _| {
        if s.ui.bots.health.key.is_empty() {
            load_health(s);
        }
    });
    if session.state.listed_bots.is_empty() {
        list = list.child(widgets::empty(
            k,
            &crate::app::icons::ROBOT,
            "No bots yet",
            "A bot is a helper with its own instructions, tools and chats.",
            None,
        ));
    }
    for bot in &session.state.listed_bots {
        let id = bot.id.clone();
        let name = session.bot_display_name(&id);
        let entry = health
            .as_ref()
            .and_then(|report| report.as_ref().ok())
            .and_then(|report| report.bots.iter().find(|entry| entry.bot == id));
        let mut detail = format!(
            "{} \u{b7} {}",
            bot.role,
            if !bot.enabled {
                "Switched off"
            } else if bot.live {
                "Running"
            } else {
                "Waiting for a server restart"
            }
        );
        if let Some(entry) = entry {
            detail.push_str(&format!(
                " \u{b7} {} turns, {} succeeded, typical {}",
                entry.turns,
                bot_health_view::success_label(entry.success_percent),
                bot_health_view::human_duration(entry.avg_ms),
            ));
        }
        let edit_id = id.clone();
        let mut copy = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                text(name.clone())
                    .font(k.ty.body_medium)
                    .color(k.c.text_base)
                    .truncate(),
            )
            .child(text(detail).font(k.ty.small).color(k.c.text_muted).wrap());
        if let Some(entry) = entry.filter(|entry| entry.needs_attention) {
            copy = copy.child(
                text(format!(
                    "Needs attention: {}",
                    entry.reason.as_deref().unwrap_or("recent turns failed")
                ))
                .font(k.ty.small)
                .color(k.c.warning.fg)
                .wrap(),
            );
        }
        list = list.child(
            row()
                .key(format!("manage-{id}"))
                .w_full()
                .items_center()
                .gap(8.0)
                .py(8.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
                .child(copy)
                .child(
                    Button::new("Edit")
                        .variant(ButtonVariant::Neutral)
                        .on_press(move |s: &mut App| open_settings(s, edit_id.clone()))
                        .build(k)
                        .key(format!("edit-{id}"))
                        .label(format!("Edit {name}")),
                ),
        );
    }
    let mut blocks = Vec::new();
    match &health {
        Some(Err(error)) => blocks.push(widgets::failed(
            k,
            &format!("Bot health could not be loaded. {error}"),
            load_health,
        )),
        None if app.ui.bots.health.pending() => {
            blocks.push(widgets::muted(k, "Loading bot health\u{2026}"));
        }
        _ => {}
    }
    blocks.push(list);
    blocks.push(
        el().child(
            Button::new("Open the library")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.session.open_page(Section::Library))
                .build(k),
        ),
    );
    widgets::page_with(
        k,
        "Bots",
        "Your helpers: what each one does and how it has been doing over 7 days.",
        Some(actions),
        blocks,
    )
}

/// Synthetic bots and chats for scenes and tests.
pub(super) fn seed(app: &mut App) {
    use serde_json::json;
    let state = &mut app.session.state;
    let bot = |id: &str, name: &str, role: &str, enabled: bool| {
        serde_json::from_value(json!({
            "id": id, "role": role, "enabled": enabled, "live": enabled,
            "display_name": name, "tools": [], "skills": [],
        }))
        .expect("synthetic bot")
    };
    state.listed_bots = vec![
        bot("main", "Sera", "orchestrator", true),
        bot("researcher", "Researcher", "specialist", true),
        bot(
            "planner",
            "Planner with a rather long display name",
            "specialist",
            true,
        ),
        bot("archivist", "Archivist", "specialist", false),
    ];
    let chat = |id: &str, kind: &str, title: &str, unread: i64, text: &str| {
        serde_json::from_value(json!({
            "id": id, "kind": kind, "title": title,
            "created_at": "2026-01-10T09:00:00Z", "updated_at": "2026-01-12T10:30:00Z",
            "last_message_at": "2026-01-12T10:30:00Z", "unread_count": unread,
            "accepts_turns": true,
            "last_message": { "role": "assistant", "text": text },
        }))
        .expect("synthetic chat")
    };
    state.conversations = vec![
        chat("dir:main", "direct", "Sera", 0, "Your week is planned."),
        chat(
            "dir:researcher",
            "direct",
            "Researcher",
            3,
            "I found two sources.",
        ),
        chat(
            "room:launch",
            "room",
            "Launch team",
            1,
            "The draft is ready to read.",
        ),
        chat(
            "group:demo",
            "group",
            "Demo folder",
            0,
            "Notes from the last review.",
        ),
    ];
    state.conversations_loaded = true;
    state.bot_chats.insert(
        "researcher".into(),
        serde_json::from_value(json!({
            "bot": "researcher", "refresh_every_turns": 40,
            "chats": [
                { "id": "dir:researcher", "bot": "researcher", "primary": true, "turns": 12,
                  "created_at": "2026-01-10T09:00:00Z" },
                { "id": "dir:chat-0a1b", "bot": "researcher", "title": "Venue shortlist",
                  "turns": 1, "created_at": "2026-01-11T09:00:00Z" },
            ],
        }))
        .expect("synthetic chat list"),
    );
    state.shipped_bots = serde_json::from_value(json!([
        { "id": "researcher", "title": "Researcher", "role": "specialist", "installed": true,
          "enabled": true, "description": "Finds and checks sources." },
        { "id": "writer", "title": "Writer", "role": "specialist", "installed": false,
          "description": "Drafts and edits text in your voice." },
    ]))
    .expect("synthetic catalog");
    state.shipped_loaded = true;
    app.session.conversation = "dir:researcher".into();
}

fn scene_chat(app: &mut App) {
    shell::signed_in(app, Section::Chat);
    seed(app);
}

pub const SCENES: &[Scene] = &[
    ("bots", scene_chat),
    ("bots-manage", |app| {
        scene_chat(app);
        app.ui.bots.manage = true;
    }),
    ("bots-empty", |app| {
        shell::signed_in(app, Section::Chat);
        app.session.state.conversations_loaded = true;
    }),
    ("bots-loading", |app| {
        shell::signed_in(app, Section::Chat);
    }),
    ("bots-new", |app| {
        scene_chat(app);
        open_new_bot(app);
    }),
    ("bots-new-chat", |app| {
        scene_chat(app);
        open_new_chat(app, None);
    }),
    ("bots-new-group", |app| {
        scene_chat(app);
        open_new_group(app);
    }),
    ("bots-team", |app| {
        scene_chat(app);
        dialogs::open_team(app);
    }),
    ("bots-settings", |app| {
        scene_chat(app);
        form::scene_settings(app);
    }),
    ("bots-delete", |app| {
        scene_chat(app);
        app.session.bot_settings.confirm_delete = Some("researcher".into());
    }),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::shell::test_support::{press, renders, runtime, shows};
    use serabot_desktop::session::Theme;

    fn scene(name: &str) -> Scene {
        *SCENES.iter().find(|(n, _)| *n == name).expect("scene")
    }

    #[test]
    fn every_scene_draws() {
        renders(SCENES);
    }

    #[test]
    fn manage_opens_from_the_sidebar_and_back_returns_to_chats() {
        let mut rt = runtime(scene("bots").1, (1280.0, 820.0), Theme::Dark);
        assert!(!rt.state.ui.bots.manage);
        press(&mut rt, "manage-bots");
        assert!(rt.state.ui.bots.manage);
        assert!(shows(&rt, "Back to chats"));
        press(&mut rt, "manage-back");
        assert!(!rt.state.ui.bots.manage);
        assert!(!shows(&rt, "Back to chats"));
    }

    #[test]
    fn days_since_1970_become_dates() {
        assert_eq!(civil_from_days(0), "1970-01-01");
        assert_eq!(civil_from_days(20_465), "2026-01-12");
    }

    #[test]
    fn the_sidebar_lists_bots_groups_and_unread() {
        let rt = runtime(scene("bots").1, (1280.0, 820.0), Theme::Dark);
        assert!(shows(&rt, "Researcher"));
        assert!(shows(&rt, "Launch team"));
        assert!(shows(&rt, "3"));
    }

    #[test]
    fn search_that_matches_nothing_offers_to_clear() {
        let mut rt = runtime(
            |app| {
                scene_chat(app);
                app.ui.bots.search = TextEdit::new("zzzz");
            },
            (1280.0, 820.0),
            Theme::Dark,
        );
        assert!(shows(&rt, "No chats match"));
        press(&mut rt, "Clear search");
        assert!(rt.state.ui.bots.search.text.is_empty());
    }

    #[test]
    fn pinning_from_the_row_menu() {
        let mut rt = runtime(scene("bots").1, (1280.0, 820.0), Theme::Dark);
        press(&mut rt, "More actions for Researcher");
        press(&mut rt, "Pin");
        assert!(rt.state.session.is_pinned("researcher"));
    }

    #[test]
    fn edit_opens_settings_and_close_leaves_them() {
        let mut app = App::offline();
        scene_chat(&mut app);
        open_settings(&mut app, "researcher".into());
        assert!(app.session.bot_settings.open);
        app.session.request_close_bot_settings();
        assert!(!app.session.bot_settings.open);
    }

    #[test]
    fn new_chat_needs_a_name_and_a_valid_id() {
        let mut rt = runtime(scene("bots-new-chat").1, (1280.0, 820.0), Theme::Dark);
        assert!(shows(&rt, "New conversation"));
        press(&mut rt, "Cancel");
        assert!(rt.state.ui.bots.dialog.is_none());
    }

    #[test]
    fn a_fetch_hands_over_its_answer() {
        let mut fetch: Fetch<u8> = Fetch::default();
        assert!(!fetch.pending());
        fetch.set("k", Ok(3));
        assert_eq!(fetch.result(), Some(Ok(3)));
        assert!(!fetch.pending());
    }
}
