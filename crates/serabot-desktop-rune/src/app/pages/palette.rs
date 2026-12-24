//! The command palette: jump to a section, a settings section, a bot, a chat
//! or a main action. Arrows move, Enter opens, Escape closes.

use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, ScrollBar as _, TextInput};
use serabot_desktop::picker_search::{best_score, split_highlights};
use serabot_desktop::session::{Section, SettingsSection, Theme, ToastTone};

use crate::app::{App, Scene, pages::bots, shell, widgets};

const MAX_ROWS: usize = 36;

#[derive(Default)]
pub struct State {
    pub open: bool,
    query: TextEdit,
    selected: usize,
    shortcuts: bool,
}

pub const SCENES: &[Scene] = &[
    ("palette", |app| {
        seed(app);
        toggle(app);
    }),
    ("palette-empty", |app| {
        seed(app);
        toggle(app);
        app.ui.palette.query = TextEdit::new("zzzzqq");
    }),
    ("palette-searching", |app| {
        seed(app);
        toggle(app);
        app.ui.palette.query = TextEdit::new("mail");
    }),
    ("palette-shortcuts", |app| {
        seed(app);
        app.ui.palette.shortcuts = true;
    }),
];

fn seed(app: &mut App) {
    shell::signed_in(app, Section::Home);
    bots::seed(app);
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Section(Section),
    Settings(SettingsSection),
    Bot(String),
    Chat(String),
    NewChat,
    NewBot,
    NewGroup,
    ComposeMail,
    Theme,
    Motion,
    Models,
    Reconnect,
    Updates,
    Shortcuts,
}

struct Entry {
    key: String,
    title: String,
    detail: String,
    keywords: String,
    group: &'static str,
    action: Action,
}

fn section_text(section: Section) -> (&'static str, &'static str, &'static str) {
    match section {
        Section::Home => (
            "Today",
            "Command center: approvals, runs, mail & tasks",
            "home today dashboard summary overview",
        ),
        Section::Chat => (
            "Chats",
            "Conversations & live agents",
            "chat messages threads bots",
        ),
        Section::Mail => (
            "Mail",
            "Inbox, search, compose & attachments",
            "email hostinger smtp imap inbox",
        ),
        Section::Tasks => (
            "Tasks",
            "Approvals, deadlines & runs",
            "todo calendar google outlook",
        ),
        Section::Projects => (
            "Projects",
            "Server project folders & files",
            "workspace code files checks",
        ),
        Section::Library => (
            "Library",
            "Generated artifacts & uploads",
            "files docs images pdf pptx xlsx",
        ),
        Section::Workflows => (
            "Workflows",
            "Multi-step plans & schedules",
            "routines automation cron",
        ),
        Section::Browser => (
            "Browser",
            "Managed profiles & pages",
            "web chrome playwright",
        ),
        Section::Memory => ("Memory", "Saved facts & retrieval", "facts recall mem0"),
        Section::Vault => (
            "Vault",
            "Sealed secrets & autofill",
            "proton pass passwords keys",
        ),
        Section::Integrations => (
            "Integrations",
            "Plugins, MCP apps & bots",
            "oauth github google microsoft whatsapp",
        ),
        Section::Providers => (
            "AI providers",
            "Models, keys, quotas & sign-in accounts",
            "claude antigravity kiro openai gemini quota",
        ),
        Section::Usage => ("Usage", "Tokens, quotas & latency", "costs budget tokens"),
        Section::Logs => ("Logs", "Runtime & audit logs", "debug diagnostics errors"),
        Section::Settings => (
            "Settings",
            "Appearance, folders & server",
            "preferences theme motion",
        ),
        Section::Conversations => (
            "All chats",
            "Every conversation, with search and archive",
            "conversations history archive export",
        ),
    }
}

const SECTIONS: [Section; 16] = [
    Section::Home,
    Section::Chat,
    Section::Conversations,
    Section::Mail,
    Section::Tasks,
    Section::Projects,
    Section::Library,
    Section::Workflows,
    Section::Browser,
    Section::Memory,
    Section::Vault,
    Section::Integrations,
    Section::Providers,
    Section::Usage,
    Section::Logs,
    Section::Settings,
];

fn entries(app: &App) -> Vec<Entry> {
    let session = &app.session;
    let mut list = Vec::new();
    let mut push = |key: String, title: String, detail: String, keywords: &str, group, action| {
        list.push(Entry {
            key,
            title,
            detail,
            keywords: keywords.to_owned(),
            group,
            action,
        });
    };
    for section in SECTIONS {
        let (title, detail, keywords) = section_text(section);
        push(
            format!("sec:{section:?}"),
            title.into(),
            detail.into(),
            keywords,
            "Workspace",
            Action::Section(section),
        );
    }
    for (key, title, detail, keywords, action) in [
        (
            "act:new-chat",
            "New conversation",
            "Start a fresh thread or room",
            "new chat thread",
            Action::NewChat,
        ),
        (
            "act:new-bot",
            "New bot",
            "Create a custom specialist bot",
            "agent assistant",
            Action::NewBot,
        ),
        (
            "act:new-group",
            "New group",
            "Assemble bots into a room",
            "team room",
            Action::NewGroup,
        ),
        (
            "act:compose-mail",
            "Compose email",
            "Open Mail with a new message",
            "write send mail",
            Action::ComposeMail,
        ),
        (
            "act:refresh-models",
            "Refresh AI models & quotas",
            "Ask the providers again",
            "providers quota",
            Action::Models,
        ),
        (
            "act:reconnect",
            "Reconnect live server stream",
            "Use when updates stop arriving",
            "events connection",
            Action::Reconnect,
        ),
        (
            "act:toggle-theme",
            "Toggle Light / Dark theme",
            "Change the colours",
            "appearance dark light",
            Action::Theme,
        ),
        (
            "act:toggle-motion",
            "Toggle Reduce motion",
            "Calmer transitions",
            "animation accessibility",
            Action::Motion,
        ),
        (
            "act:check-updates",
            "Check for updates",
            "Look for a newer desktop app",
            "upgrade version",
            Action::Updates,
        ),
        (
            "act:shortcuts",
            "Keyboard shortcuts",
            "Keys that work everywhere",
            "keys help",
            Action::Shortcuts,
        ),
    ] {
        push(
            key.into(),
            title.into(),
            detail.into(),
            keywords,
            "Actions",
            action,
        );
    }
    let mem0 = session
        .state
        .memory_settings
        .as_ref()
        .is_some_and(|view| view.mem0.available);
    for section in SettingsSection::ALL {
        if !section.visible_with_memory(session.can_admin(), mem0) {
            continue;
        }
        push(
            format!("set:{section:?}"),
            format!("Settings: {}", section.label()),
            section.description().into(),
            section.keywords(),
            "Settings",
            Action::Settings(section),
        );
    }
    for bot in session.state.listed_bots.iter().filter(|bot| bot.enabled) {
        push(
            format!("bot:{}", bot.id),
            session.bot_display_name(&bot.id),
            format!("{} \u{b7} Server route", bot.role),
            "bot agent",
            "Bots",
            Action::Bot(bot.id.clone()),
        );
    }
    for chat in session
        .state
        .conversations
        .iter()
        .filter(|chat| chat.archived_at.is_none())
        .take(24)
    {
        push(
            format!("conv:{}", chat.id),
            session.conversation_label(chat),
            chat.normalized_kind().to_string(),
            "chat conversation",
            "Chats",
            Action::Chat(chat.id.clone()),
        );
    }
    list
}

/// The rows to show: recent ones first with no query, the best matches with one.
fn matches(app: &App) -> Vec<(Entry, &'static str)> {
    let needle = app.ui.palette.query.text.trim().to_lowercase();
    let mut all = entries(app);
    if needle.is_empty() {
        let mut out = Vec::new();
        for key in &app.session.palette_recent {
            if let Some(at) = all.iter().position(|entry| &entry.key == key) {
                out.push((all.remove(at), "Recent"));
            }
        }
        out.extend(all.into_iter().map(|entry| {
            let group = entry.group;
            (entry, group)
        }));
        out.truncate(MAX_ROWS);
        return out;
    }
    let mut scored: Vec<(i64, Entry)> = all
        .into_iter()
        .filter_map(|entry| {
            best_score(
                &needle,
                &[
                    (entry.title.as_str(), 4),
                    (entry.detail.as_str(), 2),
                    (entry.keywords.as_str(), 2),
                    (entry.group, 1),
                ],
            )
            .map(|score| (i64::from(score), entry))
        })
        .collect();
    scored.sort_by_key(|item| std::cmp::Reverse(item.0));
    scored
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, entry)| {
            let group = entry.group;
            (entry, group)
        })
        .collect()
}

pub fn toggle(app: &mut App) {
    let open = !app.ui.palette.open;
    app.ui.palette = State {
        open,
        ..State::default()
    };
}

fn run(app: &mut App, key: &str, action: Action) {
    app.ui.palette = State::default();
    app.session.touch_palette_recent(key);
    match action {
        Action::Section(section) => app.session.open_page(section),
        Action::Settings(section) => app.session.open_settings_section(section),
        Action::Bot(id) => {
            app.session.open_page(Section::Chat);
            app.session.open_bot_chat(id);
        }
        Action::Chat(id) => {
            app.session.open_page(Section::Chat);
            app.session.open_conversation(id);
        }
        Action::NewChat => bots::open_new_chat(app, None),
        Action::NewBot => bots::open_new_bot(app),
        Action::NewGroup => bots::open_new_group(app),
        Action::ComposeMail => {
            app.session.mail_compose_request = true;
            app.session.open_page(Section::Mail);
        }
        Action::Theme => {
            let next = if app.session.theme == Theme::Dark {
                Theme::Light
            } else {
                Theme::Dark
            };
            app.session.set_theme(next);
        }
        Action::Motion => {
            let mut prefs = app.session.prefs.clone();
            prefs.reduce_motion = !prefs.reduce_motion;
            let on = prefs.reduce_motion;
            app.session.set_prefs(prefs);
            app.session.push_toast(
                ToastTone::Info,
                if on {
                    "Reduced motion enabled."
                } else {
                    "Reduced motion disabled."
                },
            );
        }
        Action::Models => {
            app.session.refresh_providers();
            app.session.push_toast(
                ToastTone::Info,
                "Refreshing AI providers and quotas\u{2026}",
            );
        }
        Action::Reconnect => {
            app.session.reconnect_events_now();
            app.session
                .push_toast(ToastTone::Info, "Reconnecting the live stream\u{2026}");
        }
        Action::Updates => app.session.check_updates_manual(),
        Action::Shortcuts => app.ui.palette.shortcuts = true,
    }
}

fn run_selected(app: &mut App) {
    let at = app.ui.palette.selected;
    if let Some((entry, _)) = matches(app).into_iter().nth(at) {
        run(app, &entry.key.clone(), entry.action);
    }
}

fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let count = matches(app).len();
    let at = app.ui.palette.selected;
    let next = match event.key {
        Key::Down => (at + 1).min(count.saturating_sub(1)),
        Key::Up => at.saturating_sub(1),
        Key::Enter => {
            run_selected(app);
            return true;
        }
        _ => return false,
    };
    app.ui.palette.selected = next;
    if let Some((entry, _)) = matches(app).into_iter().nth(next) {
        tx.scroll_into_view(format!("palette-{}", entry.key));
    }
    true
}

fn title_line(k: &Kit, needle: &str, title: &str) -> El {
    if needle.is_empty() || title.chars().count() > 56 {
        return text(title.to_owned())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .truncate();
    }
    row().children(
        split_highlights(needle, title)
            .into_iter()
            .map(|(part, hit)| {
                text(part).font(k.ty.ui_medium).color(if hit {
                    k.c.text_accent
                } else {
                    k.c.text_base
                })
            }),
    )
}

fn body(app: &App, k: &Kit) -> El {
    let needle = app.ui.palette.query.text.trim().to_lowercase();
    let rows = matches(app);
    let selected = app.ui.palette.selected.min(rows.len().saturating_sub(1));
    let input = TextInput::new(&app.ui.palette.query)
        .placeholder("Search screens, bots, chats and actions")
        .label("Search")
        .on_edit(|s: &mut App| &mut s.ui.palette.query)
        .on_change(|s: &mut App, _: &mut Tx| s.ui.palette.selected = 0)
        .on_submit(|s: &mut App, _: &mut Tx| run_selected(s))
        .on_key(on_key)
        .build(k)
        .key("palette-input")
        .autofocus();
    let mut list = col().w_full().gap(2.0);
    let mut last = "";
    for (at, (entry, group)) in rows.iter().enumerate() {
        if needle.is_empty() && *group != last {
            last = group;
            list = list.child(
                el().px(10.0).pt(8.0).child(
                    text(group.to_owned())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
            );
        }
        let key = entry.key.clone();
        let action = entry.action.clone();
        let mut line = row()
            .key(format!("palette-{key}"))
            .w_full()
            .min_h(36.0)
            .items_center()
            .gap(10.0)
            .px(10.0)
            .radius(k.radius.md)
            .label(entry.title.clone())
            .a11y_selected(at == selected)
            .hover_fill(k.c.hover)
            .on_press(move |s: &mut App| run(s, &key, action.clone()))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .py(4.0)
                    .child(title_line(k, &needle, &entry.title))
                    .child(
                        text(entry.detail.clone())
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .truncate(),
                    ),
            );
        if at == selected {
            line = line
                .fill(k.c.layer_02)
                .child(text("Enter").font(k.ty.small).color(k.c.text_muted));
        }
        list = list.child(line);
    }
    if rows.is_empty() {
        list = list.child(
            el().padding(16.0)
                .child(widgets::muted(k, "No matching screens, bots, or actions.")),
        );
    }
    col()
        .w_full()
        .gap(10.0)
        .child(input)
        .child(
            col()
                .key("palette-list")
                .w_full()
                .h(340.0)
                .scroll(rune::ScrollSpec::default())
                .child(list)
                .scroll_bar(k),
        )
        .child(
            text("Arrow keys to move \u{b7} Enter to open \u{b7} Esc to close")
                .font(k.ty.small)
                .color(k.c.text_muted),
        )
}

pub fn overlay(app: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) {
    bots::overlays(app, k, cx, layer);
    if app.ui.palette.open {
        Dialog::new("palette", "Go to")
            .child(body(app, k))
            .width(560.0)
            .open(true)
            .on_close(|s: &mut App| s.ui.palette = State::default())
            .build(k, layer);
    }
    if app.ui.palette.shortcuts {
        let mut list = col().w_full().gap(8.0);
        for (keys, what) in [
            ("Ctrl+K", "Open this search"),
            ("Ctrl+1 to Ctrl+8", "Open a section of the rail"),
            ("Ctrl+B", "Show or hide the chat sidebar"),
            ("Ctrl+,", "Open settings"),
            ("Esc", "Close the open window or menu"),
        ] {
            list = list.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(
                        el().w(140.0)
                            .child(text(keys).font(k.ty.ui_medium).color(k.c.text_base)),
                    )
                    .child(widgets::muted(k, what).grow(1.0).min_w(0.0)),
            );
        }
        Dialog::new("shortcuts", "Keyboard shortcuts")
            .child(list)
            .footer(
                row().w_full().justify_end().child(
                    Button::new("Done")
                        .variant(ButtonVariant::Submit)
                        .on_press(|s: &mut App| s.ui.palette.shortcuts = false)
                        .build(k),
                ),
            )
            .width(420.0)
            .open(true)
            .on_close(|s: &mut App| s.ui.palette.shortcuts = false)
            .build(k, layer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::shell::test_support::{press, renders, runtime, shows};

    #[test]
    fn every_scene_draws() {
        renders(SCENES);
    }

    #[test]
    fn a_row_opens_its_section_and_closes_the_palette() {
        let mut rt = runtime(SCENES[0].1, (1280.0, 820.0), Theme::Dark);
        // The row key, not the label: the rail's Mail tab shares the label and
        // sits under the palette's modal scrim.
        press(&mut rt, "palette-sec:Mail");
        assert!(!rt.state.ui.palette.open);
        assert_eq!(rt.state.session.section, Section::Mail);
        assert_eq!(
            rt.state.session.palette_recent.first().map(String::as_str),
            Some("sec:Mail")
        );
    }

    #[test]
    fn search_narrows_and_says_when_nothing_matches() {
        let rt = runtime(SCENES[1].1, (920.0, 620.0), Theme::Dark);
        assert!(shows(&rt, "No matching screens"));
        let mut app = App::offline();
        SCENES[2].1(&mut app);
        assert!(
            matches(&app)
                .iter()
                .any(|(entry, _)| entry.action == Action::Section(Section::Mail))
        );
    }

    #[test]
    fn arrows_and_enter_run_the_selected_row() {
        let mut app = App::offline();
        SCENES[0].1(&mut app);
        let second = matches(&app)[1].0.action.clone();
        assert_eq!(second, Action::Section(Section::Chat));
        app.ui.palette.selected = 1;
        run_selected(&mut app);
        assert_eq!(app.session.section, Section::Chat);
        assert!(!app.ui.palette.open);
    }

    #[test]
    fn toggling_twice_closes() {
        let mut app = App::offline();
        toggle(&mut app);
        assert!(app.ui.palette.open);
        toggle(&mut app);
        assert!(!app.ui.palette.open);
    }
}
