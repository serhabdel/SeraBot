use super::*;
use serabot_desktop::row_menu::RowKind;

#[component]
pub(super) fn Shell(session: Signal<Session>) -> Element {
    let section = session.read().section;
    let mut session = session;
    let overlay = use_signal(|| Overlay::None);
    // Archive, move and delete from Mail wait here for their Undo window, even after
    // the Mail page is left.
    crate::ui_mail_actions::use_mail_committer(session);
    crate::ui_mail_actions::use_mail_unread_poll(session);
    let chat = section == Section::Chat;
    let mut drawer_open = use_signal(|| false);
    let toast = use_signal(|| Option::<(String, bool)>::None);
    let undo = use_signal(|| Option::<String>::None);
    // The topbar's search button and the chat view's find bar share this flag.
    use_context_provider(|| ChatFindOpen(Signal::new(false)));
    // The topbar switcher, its History button, and the sidebar's "All chats..."
    // entry share this flag.
    let mut history_open = use_context_provider(|| ChatHistoryOpen(Signal::new(false)));
    // 0.75.4: the citation source drawer. A tapped `[cite:...]` chip sets this;
    // the CitationDrawer below reads it.
    use_context_provider(|| CitationOpen(Signal::new(None)));
    let active_conv_for_history = session.read().conversation.clone();
    let mut prev_conv_for_history = use_signal(|| active_conv_for_history.clone());
    if *prev_conv_for_history.peek() != active_conv_for_history {
        prev_conv_for_history.set(active_conv_for_history);
        history_open.0.set(false);
    }
    // A sign-in the session starts by itself (right after a save, or when an
    // error asks for one) opens its sheet here.
    let mut overlay_for_signin = overlay;
    let mut toast_for_session = toast;
    use_effect(move || {
        let wants = session.read().accounts_ui.sheet_provider.is_some();
        if wants && overlay_for_signin() == Overlay::None {
            overlay_for_signin.set(Overlay::AddAccount);
        }
        if session.read().toast.is_some() {
            session.write().flush_legacy_toast();
        }
        if let Some((msg, is_err)) = toast_for_session.take() {
            let tone = if is_err {
                serabot_desktop::session::ToastTone::Error
            } else {
                Session::infer_toast_tone(&msg)
            };
            session.write().push_toast(tone, msg);
        }
    });
    let mut hovered_toast = use_signal(|| Option::<u64>::None);
    let mut scheduled_toasts = use_signal(std::collections::HashSet::<u64>::new);
    let toast_items = session.read().toast_queue.clone();
    {
        let mut new_timers = Vec::new();
        let mut seen = scheduled_toasts.write();
        for item in &toast_items {
            if seen.insert(item.id) {
                new_timers.push((item.id, item.duration_ms));
            }
        }
        drop(seen);
        for (toast_id, duration_ms) in new_timers {
            spawn(async move {
                let mut remaining_ms = duration_ms;
                let step_ms = 250u64;
                while remaining_ms > 0 {
                    let _ = dioxus::document::eval(&format!(
                        "new Promise(r => setTimeout(r, {step_ms}))"
                    ))
                    .await;
                    if !session.read().toast_queue.iter().any(|t| t.id == toast_id) {
                        return;
                    }
                    if hovered_toast() != Some(toast_id) {
                        remaining_ms = remaining_ms.saturating_sub(step_ms);
                    }
                }
                session.write().dismiss_toast(toast_id);
                scheduled_toasts.write().remove(&toast_id);
            });
        }
    }
    let onboarding_open = chat && session.read().onboarding_ui.open;
    let settings_open = session.read().bot_settings.open;
    let preview_open = session.read().state.preview_dock_hash.is_some();
    // One stylesheet defines every avatar image; tiles only reference it.
    let avatar_css = serabot_desktop::avatars::stylesheet(&session.read().state.avatars);

    rsx! {
        style { "{avatar_css}" }
        div { class: "app-shell",
            IconRail { session, overlay, toast }
            if chat {
                Sidebar { session, overlay, drawer_open, toast, undo }
                div {
                    class: if drawer_open() { "scrim drawer-scrim open" } else { "scrim drawer-scrim" },
                    onclick: move |_| drawer_open.set(false),
                }
            }
            main { class: "main",
                if chat && !onboarding_open {
                    Topbar { session, overlay, drawer_open, toast, undo }
                }
                crate::ui_computer::ComputerBanner { session }
                StatusBanner { session }
                UpdateBanner { session }
                SessionExpiryBanner { session }
                if onboarding_open {
                    OnboardingView { session }
                } else {
                    {
                        let pane_key = if chat {
                            "pane-chat".to_owned()
                        } else {
                            format!("pane-{section:?}")
                        };
                        let pane_cls = if chat { "pane" } else { "pane pane-enter" };
                        rsx! {
                            div {
                                key: "{pane_key}",
                                class: "{pane_cls}",
                    {match section {
                        // Kept mounted across conversation switches so the DOM,
                        // observers, and WebView bridges stay warm and instant.
                        Section::Home => rsx! { crate::ui_home::HomeView { session } },
                        Section::Chat => rsx! {
                            ChatView { session, overlay }
                        },
                        Section::Mail => rsx! { crate::ui_mail::MailView { session } },
                        Section::Conversations => rsx! { ConversationsView { session } },
                        Section::Projects => rsx! { crate::ui_projects::ProjectsView { session } },
                        Section::Memory => rsx! { MemoryView { session } },
                        Section::Providers => rsx! { ProvidersView { session, overlay } },
                        Section::Browser => rsx! { BrowserView { session, overlay } },

                        Section::Tasks => rsx! { crate::ui_tasks::TasksView { session } },
                        Section::Vault => rsx! { VaultPage { session } },
                        Section::Usage => rsx! { UsagePage { session } },
                        Section::Logs => rsx! { crate::ui_logs::LogsView { session } },
                        Section::Workflows => rsx! { crate::ui_workflows::WorkflowsView { session } },
                        Section::Integrations => rsx! { crate::ui_integrations::IntegrationsView { session } },
                        Section::Library => rsx! { crate::ui_library::LibraryView { session } },
                        Section::Settings => rsx! { SettingsView { session, overlay } },
                    }}
                }
                        }
                    }
                }
            }
            div {
                class: if settings_open || preview_open {
                    "scrim inspector-scrim open"
                } else {
                    "scrim inspector-scrim"
                },
                onclick: move |_| {
                    let mut s = session.write();
                    if s.bot_settings.open {
                        s.close_bot_settings();
                    }
                    if s.state.preview_dock_hash.is_some() {
                        s.close_preview_dock();
                    }
                },
            }
            if chat || settings_open {
                SettingsPanel { session, overlay }
            }
            crate::ui_files::PreviewDock { session }
            BrowserDock { session }
            // 0.75.4: the citation source-quote drawer (hidden until a chip is tapped).
            CitationDrawer { session }
            {match overlay() {
                Overlay::NewConversation => rsx! {
                    NewConversationSheet { session, overlay }
                },
                Overlay::NewBot => rsx! {
                    NewBotSheet { session, overlay }
                },
                Overlay::NewGroup => rsx! {
                    NewGroupSheet { session, overlay }
                },
                Overlay::AddProvider => rsx! {
                    AddProviderSheet { session, overlay }
                },
                Overlay::AddAccount => rsx! {
                    AddAccountSheet { session, overlay }
                },
                Overlay::Team => rsx! {
                    TeamSheet { session, overlay }
                },
                Overlay::MeetTeam => rsx! {
                    MeetTeamSheet { session, overlay }
                },
                Overlay::Shortcuts => rsx! {
                    ShortcutsSheet { session, overlay }
                },
                Overlay::CommandPalette => rsx! {
                    CommandPaletteSheet { session, overlay }
                },
                Overlay::None => rsx! {},
            }}
            UndoBar { session, undo }
            if !toast_items.is_empty() {
                div { class: "toast-stack", "aria-live": "polite",
                    for item in toast_items {
                        {
                            let toast_id = item.id;
                            let tone_cls = item.tone.class();
                            let icon_name = item.tone.icon();
                            let dur_ms = item.duration_ms;
                            let action = item.action.clone();
                            rsx! {
                                div {
                                    key: "{toast_id}",
                                    class: "toast-card {tone_cls}",
                                    role: "status",
                                    onmouseenter: move |_| hovered_toast.set(Some(toast_id)),
                                    onmouseleave: move |_| {
                                        if hovered_toast() == Some(toast_id) {
                                            hovered_toast.set(None);
                                        }
                                    },
                                    span { class: "toast-ico",
                                        Icon { name: icon_name, size: 15 }
                                    }
                                    span { class: "toast-msg", "{item.message}" }
                                    if let Some(act) = action {
                                        button {
                                            class: "btn ghost sm toast-act",
                                            r#type: "button",
                                            onclick: move |_| {
                                                let mut s = session.write();
                                                match &act {
                                                    serabot_desktop::session::ToastAction::OpenLogs => {
                                                        s.open_settings_section(SettingsSection::Logs);
                                                    }
                                                    serabot_desktop::session::ToastAction::OpenSection(sec) => {
                                                        s.open_section(*sec);
                                                    }
                                                    serabot_desktop::session::ToastAction::OpenSettings(sec) => {
                                                        s.open_settings_section(*sec);
                                                    }
                                                }
                                                s.dismiss_toast(toast_id);
                                            },
                                            "{act.label()}"
                                        }
                                    }
                                    button {
                                        class: "icon-btn escape-close toast-close",
                                        r#type: "button",
                                        title: "Dismiss",
                                        "aria-label": "Dismiss",
                                        onclick: move |_| session.write().dismiss_toast(toast_id),
                                        Icon { name: "x", size: 14 }
                                    }
                                    div {
                                        class: "toast-progress",
                                        style: "animation-duration: {dur_ms}ms;",
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The 58 px studio navigation rail: quick command jump on top, the 7 focused
/// workspace destinations, Settings and the account below.
#[component]
pub(super) fn IconRail(
    session: Signal<Session>,
    overlay: Signal<Overlay>,
    toast: Signal<Option<(String, bool)>>,
) -> Element {
    let mut session = session;
    let mut overlay = overlay;
    let section = session.read().section;
    let waiting = session.read().state.approvals.len();
    let mail_unread = *crate::ui_mail_actions::MAIL_UNREAD.read() as usize;
    let work: [(Section, &str, &str); 4] = [
        (Section::Home, "sparkles", "Today"),
        (Section::Chat, "chat", "Chats"),
        (Section::Mail, "send", "Mail"),
        (Section::Tasks, "list", "Tasks"),
    ];
    let workspace: [(Section, &str, &str); 4] = [
        (Section::Projects, "folder", "Projects"),
        (Section::Library, "library", "Library"),
        (Section::Workflows, "workflows", "Workflows"),
        (Section::Browser, "globe", "Browser"),
    ];
    rsx! {
        nav { class: "rail", "aria-label": "Main navigation",
            button {
                id: "cmd-palette-trigger",
                class: if overlay() == Overlay::CommandPalette { "rail-btn labeled rail-jump on" } else { "rail-btn labeled rail-jump" },
                r#type: "button",
                title: "Command palette (Ctrl+K)",
                "aria-label": "Command palette",
                onclick: move |_| {
                    let next = if overlay() == Overlay::CommandPalette {
                        Overlay::None
                    } else {
                        Overlay::CommandPalette
                    };
                    overlay.set(next);
                },
                Icon { name: "search", size: 17 }
                span { class: "rail-label", "Jump" }
            }
            div { class: "rail-divider", "aria-hidden": "true" }
            for group in [work.as_slice(), workspace.as_slice()] {
                for (target, icon, label) in group.iter().copied() {
                    {
                        let badge = match target {
                            Section::Chat => waiting,
                            Section::Mail => mail_unread,
                            _ => 0,
                        };
                        let tip = match (target, badge) {
                            (_, 0) => label.to_owned(),
                            (Section::Mail, n) => format!("{label}: {n} unread"),
                            (_, n) => format!("{label}: {n} waiting for your OK"),
                        };
                        rsx! {
                            button {
                                key: "{label}",
                                class: if section == target { "rail-btn labeled on" } else { "rail-btn labeled" },
                                title: "{tip}",
                                "aria-label": "{tip}",
                                "aria-current": if section == target { "page" } else { "false" },
                                onclick: move |_| session.write().open_section(target),
                                Icon { name: icon, size: 18 }
                                span { class: "rail-label", "{label}" }
                                if badge > 0 {
                                    span { class: "rail-badge", "aria-hidden": "true", "{badge}" }
                                }
                            }
                        }
                    }
                }
                div { class: "rail-divider", "aria-hidden": "true" }
            }
            div { class: "rail-spacer" }
            button {
                class: if section == Section::Settings { "rail-btn labeled on" } else { "rail-btn labeled" },
                title: "Settings",
                "aria-label": "Settings",
                "aria-current": if section == Section::Settings { "page" } else { "false" },
                onclick: move |_| session.write().open_section(Section::Settings),
                Icon { name: "settings", size: 18 }
                span { class: "rail-label", "Settings" }
            }
            UserMenu { session, toast }
        }
    }
}

/// The new-chat menu shared by the sidebar head (a labelled "New chat"
/// button) and the composer row (a "+" icon). It opens on a "Choose a bot"
/// list; creating groups, folders and bots sits underneath.
#[component]
pub(super) fn NewMenu(
    session: Signal<Session>,
    overlay: Signal<Overlay>,
    #[props(default = false)] right: bool,
    #[props(default = false)] labelled: bool,
) -> Element {
    let mut overlay = overlay;
    let mut open = use_signal(|| false);
    let align = if right { " right" } else { "" };
    let bots: Vec<(String, String, String, String)> = {
        let state = session.read();
        state
            .state
            .listed_bots
            .iter()
            .filter(|bot| bot.enabled)
            .map(|bot| {
                (
                    bot.id.clone(),
                    state.bot_display_name(&bot.id),
                    state.bot_avatar(&bot.id),
                    bot.role.clone(),
                )
            })
            .collect()
    };
    rsx! {
        div { class: "menu-wrap",
            if labelled {
                button {
                    class: "btn primary sm new-chat-btn menu-trigger",
                    r#type: "button",
                    "aria-haspopup": "menu",
                    "aria-expanded": if open() { "true" } else { "false" },
                    onclick: move |_| open.set(!open()),
                    Icon { name: "plus", size: 14 }
                    "New chat"
                }
            } else {
                button {
                    class: "icon-btn primary menu-trigger",
                    r#type: "button",
                    title: "New chat, group or bot",
                    "aria-label": "New chat, group or bot",
                    "aria-haspopup": "menu",
                    "aria-expanded": if open() { "true" } else { "false" },
                    onclick: move |_| open.set(!open()),
                    Icon { name: "plus", size: 18 }
                }
            }
            div {
                class: if open() { format!("menu new-chat-menu open{align}") } else { format!("menu new-chat-menu{align}") },
                onkeydown: move |event: KeyboardEvent| {
                    if event.key() == Key::Escape {
                        open.set(false);
                    }
                },
                div { class: "menu-label", "Choose a bot" }
                div { class: "menu-scroll",
                    if bots.is_empty() {
                        span { class: "menu-empty caption", "No bots are available yet." }
                    }
                    for (id, name, avatar, role) in bots {
                        button {
                            key: "{id}",
                            class: "menu-item menu-bot",
                            r#type: "button",
                            onclick: {
                                let id = id.clone();
                                move |_| {
                                    open.set(false);
                                    session.write().open_bot_chat(id.clone());
                                }
                            },
                            span { class: "avatar sm bot", style: avatar_style(&id), "{avatar}" }
                            span { class: "menu-bot-copy",
                                span { class: "menu-bot-name", "{name}" }
                                span { class: "menu-bot-role", "{role}" }
                            }
                        }
                    }
                }
                div { class: "menu-sep" }
                div { class: "menu-label", "Or create" }
                // A team lives on a room: the room is created first and its
                // team is written in the same step (docs/desktop-redesign.md
                // §3.8).
                button {
                    class: "menu-item",
                    r#type: "button",
                    onclick: move |_| {
                        open.set(false);
                        overlay.set(Overlay::NewGroup);
                    },
                    Icon { name: "shield", size: 16 }
                    "New group chat"
                }
                button {
                    class: "menu-item",
                    r#type: "button",
                    onclick: move |_| {
                        open.set(false);
                        session.write().fleet.conv_kind = ConversationKind::Group;
                        overlay.set(Overlay::NewConversation);
                    },
                    Icon { name: "users", size: 16 }
                    "New folder"
                }
                button {
                    class: "menu-item",
                    r#type: "button",
                    onclick: move |_| {
                        open.set(false);
                        session.write().fleet.conv_kind = ConversationKind::Section;
                        overlay.set(Overlay::NewConversation);
                    },
                    Icon { name: "folder", size: 16 }
                    "New section"
                }
                button {
                    class: "menu-item",
                    r#type: "button",
                    onclick: move |_| {
                        open.set(false);
                        overlay.set(Overlay::NewBot);
                    },
                    Icon { name: "robot", size: 16 }
                    "New bot"
                }
                button {
                    class: "menu-item",
                    r#type: "button",
                    onclick: move |_| {
                        open.set(false);
                        session.write().open_meet_team();
                        overlay.set(Overlay::MeetTeam);
                    },
                    Icon { name: "users", size: 16 }
                    "Meet your team"
                }
            }
        }
    }
}
/// Inline SVG pin button: toggles a bot id or conversation id in the pin
/// list. Stops propagation so it never triggers the surrounding row.
#[component]
pub(crate) fn PinToggle(session: Signal<Session>, id: String, pinned: bool) -> Element {
    rsx! {
        button {
            class: if pinned { "pin-toggle pinned" } else { "pin-toggle" },
            title: if pinned { "Unpin" } else { "Pin" },
            "aria-label": if pinned { "Unpin" } else { "Pin" },
            onclick: move |event| {
                event.stop_propagation();
                session.write().toggle_pin(id.clone());
            },
            svg {
                width: 13,
                height: 13,
                "viewBox": "0 0 24 24",
                fill: "none",
                stroke: "currentColor",
                "stroke-width": 1.8,
                "stroke-linecap": "round",
                "stroke-linejoin": "round",
                path { d: "M9 4h6l1.2 7 2.3 2.3V16H5.5v-2.7L7.8 11 9 4zM12 16v4.5" }
            }
        }
    }
}

#[component]
pub(super) fn Sidebar(
    session: Signal<Session>,
    overlay: Signal<Overlay>,
    drawer_open: Signal<bool>,
    toast: Signal<Option<(String, bool)>>,
    undo: Signal<Option<String>>,
) -> Element {
    let mut overlay = overlay;
    let mut drawer_open = drawer_open;
    let mut toast = toast;
    let mut search = use_signal(String::new);
    let mut collapsed = use_signal(HashSet::<String>::new);
    let mut renaming = use_signal(|| Option::<(String, String)>::None);
    // Which row's "more actions" menu is open (by row id).
    let menu = use_signal(|| Option::<String>::None);
    let mut history_open = use_context::<ChatHistoryOpen>().0;
    let needle = search().trim().to_lowercase();
    let current = session.read().conversation.clone();
    let loaded = session.read().state.conversations_loaded;
    let pins = session.read().pins.clone();
    let items = {
        let state = session.read();
        let bots = &state.state.listed_bots;
        let conversations = &state.state.conversations;
        let matches = |label: &str, subtitle: &str| {
            needle.is_empty()
                || label.to_lowercase().contains(&needle)
                || subtitle.to_lowercase().contains(&needle)
        };
        let bot_chats: HashSet<String> = bots.iter().map(|bot| format!("dir:{}", bot.id)).collect();
        let mut items = Vec::new();

        // A bot shows when its name matches or one of its chats does, so the
        // search (and Ctrl+K, which focuses it) can jump straight to a chat.
        let bot_rows = bots
            .iter()
            .filter(|bot| {
                matches(
                    &state.bot_display_name(&bot.id),
                    &format!("bot {}", bot.role),
                ) || !serabot_desktop::bot_chats::chats_matching(
                    state.state.bot_chats.get(&bot.id),
                    &needle,
                )
                .is_empty()
            })
            .collect::<Vec<_>>();
        if needle.is_empty() || !bot_rows.is_empty() {
            let key = "group:bots".to_owned();
            let is_collapsed = collapsed().contains(&key);
            items.push(RailItem::Header {
                key: key.clone(),
                title: "Bots".into(),
                count: bots.len(),
                total: Some(state.state.shipped_bots.len()).filter(|total| *total > bots.len()),
                collapsed: is_collapsed,
            });
            if !is_collapsed {
                // 0.63: pinned bots, then recent ones, then the rest A to Z,
                // with a quiet sub-heading when more than one group shows.
                let today = super::today_utc_date();
                let keys: Vec<serabot_desktop::bot_groups::BotKey> = bot_rows
                    .iter()
                    .map(|bot| {
                        let id = format!("dir:{}", bot.id);
                        let main = conversations.iter().find(|c| c.id == id);
                        serabot_desktop::bot_groups::BotKey {
                            name: state.bot_display_name(&bot.id),
                            pinned: pins.contains(&bot.id),
                            unread: main.map(|c| c.unread_count).unwrap_or(0),
                            last_at: main.and_then(|c| c.last_message_at.clone()),
                        }
                    })
                    .collect();
                let ordered = serabot_desktop::bot_groups::order(&keys, &today);
                let groups_shown = ordered
                    .iter()
                    .map(|(_, group)| *group)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len();
                let mut last_group = None;
                let sorted_rows: Vec<_> = ordered
                    .into_iter()
                    .map(|(index, group)| (bot_rows[index], group))
                    .collect();
                for (bot, group) in sorted_rows {
                    if needle.is_empty() && groups_shown > 1 && last_group != Some(group) {
                        items.push(RailItem::SubHeader {
                            key: format!("bots:{}", group.title()),
                            title: group.title().to_owned(),
                        });
                    }
                    last_group = Some(group);
                    let id = format!("dir:{}", bot.id);
                    let main_unread = conversations
                        .iter()
                        .find(|conversation| conversation.id == id)
                        .map(|conversation| conversation.unread_count)
                        .unwrap_or(0);
                    let chats = state
                        .state
                        .bot_chats
                        .get(&bot.id)
                        .map(serabot_desktop::bot_chats::live_chats)
                        .unwrap_or_default();
                    // The bot's badge covers its other chats too.
                    let other_unread: Vec<i64> = chats
                        .iter()
                        .filter(|chat| chat.id != id)
                        .filter_map(|chat| {
                            conversations
                                .iter()
                                .find(|conversation| conversation.id == chat.id)
                                .map(|conversation| conversation.unread_count)
                        })
                        .collect();
                    let unread = chat_feed::rolled_up_unread(main_unread, &other_unread);
                    let extra = chats.iter().filter(|chat| !chat.primary).count();
                    let has_active = chats.iter().any(|chat| chat.id == current);
                    // The latest message of the bot's main chat reads better
                    // than repeating its role on every row.
                    let subtitle = conversations
                        .iter()
                        .find(|conversation| conversation.id == id)
                        .filter(|conversation| {
                            conversation
                                .last_message
                                .as_ref()
                                .is_some_and(|last| !last.text.trim().is_empty())
                        })
                        .map(|conversation| state.conversation_list_subtitle(conversation))
                        .unwrap_or_else(|| capitalise_role(&bot.role));
                    let bot_active = id == current || has_active;
                    items.push(RailItem::Bot {
                        active: bot_active,
                        pinned: pins.contains(&bot.id),
                        id,
                        label: state.bot_display_name(&bot.id),
                        role: bot.role.clone(),
                        subtitle,
                        avatar: state.bot_avatar(&bot.id),
                        enabled: bot.enabled,
                        live: bot.live,
                        unread,
                        extra_chats: extra,
                    });
                    if bot_active && needle.is_empty() && chats.len() > 1 {
                        let recent_key = format!("recent:{}", bot.id);
                        let recent_closed = collapsed().contains(&recent_key);
                        items.push(RailItem::RecentChatsToggle {
                            key: recent_key,
                            count: chats.len(),
                            collapsed: recent_closed,
                        });
                        if !recent_closed {
                            let now_secs = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let (shown, hidden) =
                                serabot_desktop::bot_chats::visible_chats(&chats, false, &current);
                            for chat in shown {
                                let unread = conversations
                                    .iter()
                                    .find(|c| c.id == chat.id)
                                    .map(|c| c.unread_count)
                                    .unwrap_or(0);
                                let raw_stamp = chat
                                    .last_message_at
                                    .as_deref()
                                    .unwrap_or(chat.created_at.as_str());
                                let rel_time = if raw_stamp.trim().is_empty() {
                                    String::new()
                                } else {
                                    serabot_desktop::bot_chats::format_relative_time(
                                        raw_stamp, now_secs,
                                    )
                                };
                                let title = if chat.id == current {
                                    let active_title = state.conversation_title();
                                    let base = serabot_desktop::bot_chats::chat_title(chat);
                                    if !active_title.is_empty()
                                        && base.starts_with("New conversation")
                                    {
                                        active_title
                                    } else {
                                        base
                                    }
                                } else {
                                    serabot_desktop::bot_chats::chat_title(chat)
                                };
                                items.push(RailItem::BotChatRow {
                                    id: chat.id.clone(),
                                    title,
                                    primary: chat.primary,
                                    active: chat.id == current,
                                    unread,
                                    turns: chat.turns,
                                    rel_time,
                                    full_stamp: raw_stamp.to_owned(),
                                });
                            }
                            let total = chats.len();
                            if hidden > 0 || total > 1 {
                                items.push(RailItem::BotAllChats {
                                    bot_id: bot.id.clone(),
                                    total,
                                });
                            }
                        }
                    }
                }
                if needle.is_empty() && state.state.shipped_bots.len() > bots.len() {
                    items.push(RailItem::AddBots);
                }
            }
        }

        for section in conversations
            .iter()
            .filter(|conversation| conversation.normalized_kind() == "section")
        {
            let children = conversations
                .iter()
                .filter(|conversation| {
                    conversation.parent_id.as_deref() == Some(&section.id)
                        && !bot_chats.contains(&conversation.id)
                })
                .collect::<Vec<_>>();
            let mut rows = Vec::new();
            for child in &children {
                let label = state.conversation_label(child);
                let subtitle = state.conversation_list_subtitle(child);
                if matches(&label, &subtitle) {
                    rows.push(RailItem::Thread {
                        id: child.id.clone(),
                        label,
                        subtitle,
                        depth: 1,
                        active: child.id == current,
                        unread: child.unread_count,
                        archived: false,
                        pinned: pins.contains(&child.id),
                    });
                }
                if child.normalized_kind() == "group" {
                    for grand in conversations.iter().filter(|conversation| {
                        conversation.parent_id.as_deref() == Some(&child.id)
                            && !bot_chats.contains(&conversation.id)
                    }) {
                        let label = state.conversation_label(grand);
                        let subtitle = state.conversation_list_subtitle(grand);
                        if matches(&label, &subtitle) {
                            rows.push(RailItem::Thread {
                                id: grand.id.clone(),
                                label,
                                subtitle,
                                depth: 2,
                                active: grand.id == current,
                                unread: grand.unread_count,
                                archived: false,
                                pinned: pins.contains(&grand.id),
                            });
                        }
                    }
                }
            }
            if needle.is_empty() || !rows.is_empty() {
                let is_collapsed = collapsed().contains(&section.id);
                items.push(RailItem::Header {
                    key: section.id.clone(),
                    title: state.conversation_label(section),
                    count: rows.len(),
                    total: None,
                    collapsed: is_collapsed,
                });
                if !is_collapsed {
                    items.extend(rows);
                }
            }
        }

        let mut roots = conversations
            .iter()
            .filter(|conversation| {
                conversation.parent_id.is_none()
                    && conversation.normalized_kind() != "section"
                    && !bot_chats.contains(&conversation.id)
                    && !serabot_desktop::bot_chats::is_extra_chat_id(&conversation.id)
            })
            .collect::<Vec<_>>();
        roots.sort_by(|left, right| {
            let left_room = left.normalized_kind() == "room";
            let right_room = right.normalized_kind() == "room";
            right_room
                .cmp(&left_room)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
        });
        let room_total = roots
            .iter()
            .filter(|conversation| conversation.normalized_kind() == "room")
            .count();
        let direct_total = roots.len().saturating_sub(room_total);
        let mut rooms_added = false;
        let mut directs_added = false;
        for conversation in roots {
            let is_room = conversation.normalized_kind() == "room";
            let label = state.conversation_label(conversation);
            let subtitle = state.conversation_list_subtitle(conversation);
            if !matches(&label, &subtitle) {
                continue;
            }
            let (key, title, added) = if is_room {
                ("group:rooms", "Groups", &mut rooms_added)
            } else {
                ("group:directs", "Chats", &mut directs_added)
            };
            if !*added {
                *added = true;
                let is_collapsed = collapsed().contains(key);
                items.push(RailItem::Header {
                    key: key.to_owned(),
                    title: title.to_owned(),
                    count: if is_room { room_total } else { direct_total },
                    total: None,
                    collapsed: is_collapsed,
                });
            }
            let is_collapsed = collapsed().contains(key);
            if !is_collapsed {
                items.push(RailItem::Thread {
                    id: conversation.id.clone(),
                    label,
                    subtitle,
                    depth: 0,
                    active: conversation.id == current,
                    unread: conversation.unread_count,
                    archived: false,
                    pinned: pins.contains(&conversation.id),
                });
            }
        }

        // An empty Archived section is chrome that announces its own emptiness;
        // it only appears once something is actually archived.
        if needle.is_empty() && !state.state.archived.is_empty() {
            let archived = &state.state.archived;
            let is_collapsed = collapsed().contains("group:archived");
            items.push(RailItem::Header {
                key: "group:archived".to_owned(),
                title: "Archived".into(),
                count: archived.len(),
                total: None,
                collapsed: is_collapsed,
            });
            if !is_collapsed {
                for conversation in archived {
                    items.push(RailItem::Thread {
                        id: conversation.id.clone(),
                        label: state.conversation_label(conversation),
                        subtitle: state.conversation_list_subtitle(conversation),
                        depth: 0,
                        active: false,
                        unread: 0,
                        archived: true,
                        pinned: pins.contains(&conversation.id),
                    });
                }
            }
        }
        items
    };
    let list_empty = items.is_empty();
    let searching = !needle.is_empty();
    rsx! {
        aside {
            class: if drawer_open() { "sidebar open" } else { "sidebar" },
            "aria-label": "Conversations",
            div { class: "sidebar-head",
                h2 { class: "list-title", "Chats" }
                NewMenu { session, overlay, right: true, labelled: true }
            }
            div { class: "sidebar-search",
                span { class: "search-glyph", Icon { name: "search", size: 15 } }
                input {
                    class: "input",
                    id: "global-search",
                    value: "{search}",
                    placeholder: "Search chats (Ctrl+K)",
                    "aria-label": "Search chats and bots",
                    oninput: move |event| search.set(event.value()),
                    onkeydown: move |event: KeyboardEvent| {
                        if event.key() == Key::Escape && !search().is_empty() {
                            event.stop_propagation();
                            search.set(String::new());
                        }
                    },
                }
                if searching {
                    button {
                        class: "icon-btn search-clear",
                        r#type: "button",
                        title: "Clear search",
                        "aria-label": "Clear search",
                        onclick: move |_| search.set(String::new()),
                        Icon { name: "x", size: 13 }
                    }
                }
            }
            div { class: "thread-list",
                if !loaded {
                    div { class: "skeleton row", " " }
                    div { class: "skeleton row", " " }
                    div { class: "skeleton row", " " }
                    div { class: "skeleton row", " " }
                }
                if loaded && list_empty {
                    div { class: "empty compact",
                        h2 { class: "empty-title",
                            if searching { "No chats match" } else { "No chats yet" }
                        }
                        p { class: "empty-text",
                            if searching { "Try a different word, or clear the search." } else { "Start a conversation with one of your bots." }
                        }
                        if searching {
                            button { class: "btn", onclick: move |_| search.set(String::new()), "Clear search" }
                        } else {
                            button {
                                class: "btn primary",
                                onclick: move |_| {
                                    session.write().fleet.conv_kind = ConversationKind::Direct;
                                    overlay.set(Overlay::NewConversation);
                                },
                                Icon { name: "plus", size: 16 }
                                "New chat"
                            }
                        }
                    }
                }
                for item in items {
                    {match item {
                        RailItem::Header { key, title, count, total, collapsed: closed } => {
                            let toggle = key.clone();
                            rsx! {
                                button {
                                    key: "{key}",
                                    class: "thread-group",
                                    r#type: "button",
                                    "aria-expanded": if closed { "false" } else { "true" },
                                    onclick: move |_| {
                                        let mut set = collapsed.write();
                                        let opening = set.contains(&toggle);
                                        if opening {
                                            set.remove(&toggle);
                                        } else {
                                            set.insert(toggle.clone());
                                        }
                                        // The first open of Archived fetches it.
                                        if opening && toggle == "group:archived" {
                                            session.write().load_archived();
                                        }
                                    },
                                    Icon { name: if closed { "chevron-right" } else { "chevron-down" }, size: 12 }
                                    span { class: "thread-title", "{title}" }
                                    if let Some(total) = total {
                                        span {
                                            class: "thread-count",
                                            title: "{count} of {total} built-in bots",
                                            "{count}"
                                        }
                                    } else {
                                        span { class: "thread-count", "{count}" }
                                    }
                                }
                            }
                        },
                        RailItem::SubHeader { key, title } => rsx! {
                            div { key: "{key}", class: "rail-subhead", role: "presentation", "{title}" }
                        },
                        RailItem::AddBots => rsx! {
                            button {
                                class: "thread-add",
                                r#type: "button",
                                title: "See every built-in bot and add the ones you do not have",
                                onclick: move |_| {
                                    drawer_open.set(false);
                                    session.write().open_bots_tab();
                                },
                                span { class: "thread-add-icon", Icon { name: "plus", size: 14 } }
                                "Add more bots"
                            }
                        },
                        RailItem::Bot { id, label, role, subtitle, avatar, active, enabled, live, unread, pinned, extra_chats } => {
                            let pin_id = id.strip_prefix("dir:").unwrap_or(&id).to_owned();
                            let removable = serabot_desktop::can_remove_bot(&pin_id, &role);
                            let now = Instant::now();
                            let act = session.read().state.working.activity_of(&pin_id, now);
                            let act_attr = activity_attr(
                                session.read().state.working.activity_kind_of(&pin_id, now),
                            );
                            let act_label = act.as_ref().map(BotActivity::label).unwrap_or_default();
                            rsx! {
                                div {
                                    key: "{id}",
                                    class: if active { "thread active" } else { "thread" },
                                    "data-activity": act_attr,
                                    oncontextmenu: {
                                        let id = id.clone();
                                        let mut menu = menu;
                                        move |event: MouseEvent| {
                                            event.prevent_default();
                                            menu.set(Some(id.clone()));
                                        }
                                    },
                                    button {
                                        class: "thread-main thread-bot",
                                        onclick: {
                                            let id = id.clone();
                                            move |_| {
                                                let bot = id.strip_prefix("dir:").unwrap_or(&id).to_owned();
                                                drawer_open.set(false);
                                                session.write().open_bot_chat(bot);
                                            }
                                        },
                                        span { class: "avatar-wrap", "data-activity": act_attr,
                                            span { class: "avatar bot", "data-activity": act_attr, style: conversation_avatar_style(&id), "{avatar}" }
                                        }
                                        div { class: "thread-copy",
                                            span { class: "thread-title", "{label}" }
                                            if act.is_some() {
                                                span { class: "thread-meta working-label", role: "status", "{act_label}" }
                                            }
                                            span { class: "thread-meta",
                                                if enabled { "{subtitle}" } else { "{subtitle} · disabled" }
                                            }
                                        }
                                        if extra_chats > 0 {
                                            span {
                                                class: "bot-chat-count",
                                                title: "{extra_chats + 1} chats",
                                                "{extra_chats + 1}"
                                            }
                                        }
                                        if let Some(badge) = chat_feed::unread_badge(unread) {
                                            span {
                                                class: "unread-badge",
                                                role: "img",
                                                "aria-label": "{chat_feed::unread_label(unread)}",
                                                "{badge}"
                                            }
                                        }
                                    }
                                    // Liveness dots only render for the
                                    // exception (restart required); five
                                    // identical green dots say nothing.
                                    if !live {
                                        span { class: "thread-dot off", title: "restart required" }
                                    }
                                    {
                                        let mut menu = menu;
                                        let row_id = id.clone();
                                        let open_id = id.clone();
                                        rsx! {
                                            button {
                                                class: "row-new",
                                                title: "New chat with {label}",
                                                "aria-label": "New chat with {label}",
                                                disabled: !enabled,
                                                onclick: {
                                                    let bot = pin_id.clone();
                                                    move |event| {
                                                        event.stop_propagation();
                                                        drawer_open.set(false);
                                                        session.write().new_bot_chat(bot.clone());
                                                    }
                                                },
                                                Icon { name: "plus", size: 15 }
                                            }
                                            button {
                                                class: "row-more",
                                                title: "More actions",
                                                "aria-label": "More actions for {label}",
                                                "aria-haspopup": "menu",
                                                "aria-expanded": if menu().as_deref() == Some(row_id.as_str()) { "true" } else { "false" },
                                                onclick: move |event| {
                                                    event.stop_propagation();
                                                    menu.set(Some(open_id.clone()));
                                                },
                                                Icon { name: "dots", size: 16 }
                                            }
                                            if menu().as_deref() == Some(row_id.as_str()) {
                                                RowMenu {
                                                    session,
                                                    toast,
                                                    undo,
                                                    renaming,
                                                    menu,
                                                    id: row_id.clone(),
                                                    pin_id: pin_id.clone(),
                                                    label: label.clone(),
                                                    kind: RowKind::Bot {
                                                        enabled,
                                                        removable,
                                                        needs_setup: !enabled && role != "orchestrator",
                                                    },
                                                    pinned,
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        RailItem::RecentChatsToggle { key, count, collapsed: closed } => {
                            let toggle = key.clone();
                            rsx! {
                                button {
                                    key: "{key}",
                                    class: "sidebar-recent-toggle",
                                    r#type: "button",
                                    "aria-expanded": if closed { "false" } else { "true" },
                                    onclick: move |_| {
                                        let mut set = collapsed.write();
                                        if set.contains(&toggle) {
                                            set.remove(&toggle);
                                        } else {
                                            set.insert(toggle.clone());
                                        }
                                    },
                                    Icon { name: if closed { "chevron-right" } else { "chevron-down" }, size: 11 }
                                    span { class: "sidebar-recent-label", "Recent chats" }
                                    span { class: "sidebar-recent-count", "{count}" }
                                }
                            }
                        },
                        RailItem::BotChatRow { id, title, primary, active, unread, turns, rel_time, full_stamp } => {
                            let turns_text = if turns > 0 {
                                serabot_desktop::bot_chats::format_turn_count(turns)
                            } else {
                                String::new()
                            };
                            let mut meta_parts = Vec::new();
                            if primary {
                                meta_parts.push("Main".to_owned());
                            }
                            if !turns_text.is_empty() {
                                meta_parts.push(turns_text);
                            }
                            if !rel_time.is_empty() {
                                meta_parts.push(rel_time.clone());
                            }
                            let meta = meta_parts.join(" \u{00b7} ");
                            let tip = if full_stamp.is_empty() {
                                title.clone()
                            } else {
                                format!("{title} \u{2014} {}", stamp(&full_stamp))
                            };
                            rsx! {
                                button {
                                    key: "{id}",
                                    class: if active { "sidebar-recent-row active" } else { "sidebar-recent-row" },
                                    r#type: "button",
                                    title: "{tip}",
                                    onclick: {
                                        let id = id.clone();
                                        move |_| {
                                            drawer_open.set(false);
                                            session.write().open_conversation(id.clone());
                                        }
                                    },
                                    Icon { name: if active { "check" } else { "chat" }, size: 13 }
                                    div { class: "sidebar-recent-copy",
                                        span { class: "sidebar-recent-title", "{title}" }
                                        if !meta.is_empty() {
                                            span { class: "sidebar-recent-meta", "{meta}" }
                                        }
                                    }
                                    if let Some(badge) = chat_feed::unread_badge(unread) {
                                        span {
                                            class: "unread-badge",
                                            role: "img",
                                            "aria-label": "{chat_feed::unread_label(unread)}",
                                            "{badge}"
                                        }
                                    }
                                }
                            }
                        },
                        RailItem::BotAllChats { bot_id, total } => rsx! {
                            button {
                                key: "bot-all:{bot_id}",
                                class: "sidebar-recent-all",
                                r#type: "button",
                                title: "Search and browse all {total} chats with this bot",
                                onclick: move |_| {
                                    drawer_open.set(false);
                                    history_open.set(true);
                                    let _ = dioxus::document::eval(
                                        "requestAnimationFrame(() => { const el = document.getElementById('chat-history-search'); if (el) el.focus(); })",
                                    );
                                },
                                Icon { name: "history", size: 12 }
                                span { "All chats\u{2026}" }
                                span { class: "sidebar-recent-count", "{total}" }
                            }
                        },
                        RailItem::Thread { id, label, subtitle, depth, active, unread, archived, pinned } => {
                            let editing = renaming().as_ref().map(|(edit, _)| edit == &id).unwrap_or(false);
                            let now = Instant::now();
                            let act = session
                                .read()
                                .state
                                .working
                                .conversation_working(&id, now)
                                .then_some(BotActivity::Working(None));
                            let act_attr = activity_attr(
                                session
                                    .read()
                                    .state
                                    .working
                                    .conversation_activity_kind(&id, now),
                            );
                            let act_label = act.as_ref().map(BotActivity::label).unwrap_or_default();
                            rsx! {
                                div {
                                    key: "{id}",
                                    class: if active { "thread active" } else { "thread" },
                                    "data-activity": act_attr,
                                    style: format!("--depth: {depth};"),
                                    oncontextmenu: {
                                        let id = id.clone();
                                        let mut menu = menu;
                                        move |event: MouseEvent| {
                                            event.prevent_default();
                                            menu.set(Some(id.clone()));
                                        }
                                    },
                                    if editing {
                                        div { class: "thread-rename",
                                            input {
                                                class: "input",
                                                autofocus: true,
                                                "data-rename-init": "{renaming().as_ref().map(|(_, text)| text.clone()).unwrap_or_default()}",
                                                onmounted: move |_| {
                                                    document::eval(
                                                        "(() => { const el = document.querySelector('.thread-rename input[data-rename-init]'); if (!el) return; el.value = el.getAttribute('data-rename-init') || ''; el.removeAttribute('data-rename-init'); el.setSelectionRange(el.value.length, el.value.length); })()",
                                                    );
                                                },
                                                oninput: move |event| {
                                                    if let Some((_, text)) = renaming.write().as_mut() {
                                                        *text = event.value();
                                                    }
                                                },
                                                onkeydown: {
                                                    let id = id.clone();
                                                    move |event: KeyboardEvent| {
                                                        if event.key() == Key::Enter {
                                                            event.prevent_default();
                                                            if let Some((_, text)) = renaming() {
                                                                if text.trim().is_empty() {
                                                                    toast.set(Some(("A name is required.".into(), true)));
                                                                } else {
                                                                    session.write().rename_conversation(id.clone(), text);
                                                                    toast.set(Some(("Renamed.".into(), false)));
                                                                }
                                                            }
                                                            renaming.set(None);
                                                        }
                                                        if event.key() == Key::Escape {
                                                            renaming.set(None);
                                                        }
                                                    }
                                                },
                                            }
                                            button {
                                                class: "icon-btn",
                                                title: "Save name",
                                                "aria-label": "Save name",
                                                onclick: {
                                                    let id = id.clone();
                                                    move |_| {
                                                        if let Some((_, text)) = renaming() {
                                                            if text.trim().is_empty() {
                                                                toast.set(Some(("A name is required.".into(), true)));
                                                            } else {
                                                                session.write().rename_conversation(id.clone(), text);
                                                                toast.set(Some(("Renamed.".into(), false)));
                                                            }
                                                        }
                                                        renaming.set(None);
                                                    }
                                                },
                                                Icon { name: "check", size: 16 }
                                            }
                                        }
                                    } else {
                                        button {
                                            class: "thread-main thread-bot",
                                            onclick: {
                                                let id = id.clone();
                                                move |_| {
                                                    drawer_open.set(false);
                                                    session.write().open_conversation(id.clone());
                                                }
                                            },
                                            span { class: "avatar-wrap", "data-activity": act_attr,
                                                span {
                                                    class: if id.starts_with("room:") { "avatar bot group" } else { "avatar bot" },
                                                    "data-activity": act_attr,
                                                    style: conversation_avatar_style(&id),
                                                    "{initial_of(&label)}"
                                                }
                                            }
                                            div { class: "thread-copy",
                                                span { class: "thread-title", "{label}" }
                                                if act.is_some() {
                                                    span { class: "thread-meta working-label", role: "status", "{act_label}" }
                                                }
                                                span { class: "thread-meta", "{subtitle}" }
                                            }
                                            if !archived {
                                                if let Some(badge) = chat_feed::unread_badge(unread) {
                                                    span {
                                                        class: "unread-badge",
                                                        role: "img",
                                                        "aria-label": "{chat_feed::unread_label(unread)}",
                                                        "{badge}"
                                                    }
                                                }
                                            }
                                        }
                                        {
                                            let mut menu = menu;
                                            let row_id = id.clone();
                                            let open_id = id.clone();
                                            rsx! {
                                                button {
                                                    class: "row-more",
                                                    title: "More actions",
                                                    "aria-label": "More actions for {label}",
                                                    "aria-haspopup": "menu",
                                                    "aria-expanded": if menu().as_deref() == Some(row_id.as_str()) { "true" } else { "false" },
                                                    onclick: move |event| {
                                                        event.stop_propagation();
                                                        menu.set(Some(open_id.clone()));
                                                    },
                                                    Icon { name: "dots", size: 16 }
                                                }
                                                if menu().as_deref() == Some(row_id.as_str()) {
                                                    RowMenu {
                                                        session,
                                                        toast,
                                                        undo,
                                                        renaming,
                                                        menu,
                                                        id: row_id.clone(),
                                                        pin_id: row_id.clone(),
                                                        label: label.clone(),
                                                        kind: if row_id.starts_with("room:") {
                                                            RowKind::Group { archived }
                                                        } else {
                                                            RowKind::Thread { archived }
                                                        },
                                                        pinned,
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    }}
                }
            }
            RunsSidebar { session }
        }
    }
}

/// Server step icon names to the console's icon set.
pub(super) fn step_icon(name: &str) -> &'static str {
    match name {
        "globe" => "globe",
        "search" | "eye" => "search",
        "image" => "image",
        "file" => "folder",
        "brain" => "memory",
        "mail" => "send",
        "lock" => "lock",
        "chart" => "grid",
        "bot" => "robot",
        "mic" => "mic",
        _ => "bolt",
    }
}

/// One live step: connector name, a one-line summary, a spinner or a tick,
/// and Approve / Deny when it waits. Decisions use the approvals API, so the
/// gateway still binds and audits them. Inputs and results stay behind a
/// disclosure; secrets were masked before they reached this view.
#[component]
pub(super) fn ActivityRow(mut session: Signal<Session>, step: Step) -> Element {
    let state_class = match step.phase {
        StepPhase::Running | StepPhase::Progress => "step running",
        StepPhase::Done => "step done",
        StepPhase::Failed => "step failed",
        StepPhase::WaitingApproval => "step waiting",
    };
    let status_word = match step.phase {
        StepPhase::Running => "Running",
        StepPhase::Progress => "Still working",
        StepPhase::Done => "Done",
        StepPhase::Failed => "Failed",
        StepPhase::WaitingApproval => "Waiting for your approval",
    };
    let title = step.title.clone().unwrap_or_else(|| step.label.clone());
    let summary = (step.title.is_some() && step.label != title).then(|| step.label.clone());
    // A running step shows its live elapsed time (`4s`), never the static
    // word "Running": a long tool call visibly ages on the 1s repaint.
    // Finished steps keep their reported duration.
    let elapsed = step.elapsed_ms(Instant::now());
    let duration = if step.phase.spinning() {
        elapsed.map(serabot_desktop::activity::format_duration)
    } else {
        step.duration_ms
            .map(serabot_desktop::activity::format_duration)
    };
    let approval = step.approval_id.clone();
    let can_retry = session.read().state.can_send();
    // Only a retryable failed step ever uses the last message: the other
    // rows of a long run skip the scan and the clone.
    let last_user = if step.phase == StepPhase::Failed && step.action == StepAction::Retry {
        session
            .read()
            .state
            .messages
            .iter()
            .rev()
            .find_map(|message| {
                (message.role == Role::User && !message.content.trim().is_empty())
                    .then(|| message.content.clone())
            })
    } else {
        None
    };
    let has_body = step.input_summary.is_some()
        || !step.cards.is_empty()
        || step.detail.is_some()
        || step.result_summary.is_some();
    let described = if step.phase.spinning() {
        match elapsed.map(serabot_desktop::activity::format_duration) {
            Some(elapsed) => format!("{title}, running {elapsed}"),
            None => format!("{title}, running"),
        }
    } else {
        format!("{title}, {status_word}")
    };
    rsx! {
        div { class: "{state_class}", role: "group", "aria-label": "{described}",
            div { class: "step-head",
                span { class: "step-status", "aria-hidden": "true",
                    match step.phase {
                        StepPhase::Running | StepPhase::Progress => rsx! { span { class: "step-spin" } },
                        StepPhase::Done => rsx! { Icon { name: "check", size: 13 } },
                        StepPhase::Failed => rsx! { Icon { name: "x", size: 13 } },
                        StepPhase::WaitingApproval => rsx! { Icon { name: "lock", size: 13 } },
                    }
                }
                span { class: "step-icon", "aria-hidden": "true",
                    if let Some(group) = step.icon.strip_prefix("file:") {
                        match file_icons::file_type_image_src(group) {
                            Some(src) => rsx! {
                                img {
                                    class: "step-file-icon",
                                    src: "{src}",
                                    width: "14",
                                    height: "14",
                                    draggable: "false",
                                    alt: "",
                                }
                            },
                            None => rsx! { Icon { name: "folder", size: 14 } },
                        }
                    } else {
                        Icon { name: step_icon(&step.icon), size: 14 }
                    }
                }
                div { class: "step-copy",
                    span { class: "step-title", "{title}" }
                    if let Some(summary) = summary.clone() {
                        span { class: "step-label", "{summary}" }
                    }
                }
                if let Some(duration) = duration.clone() {
                    span { class: "step-time", "{duration}" }
                }
            }
            if step.phase == StepPhase::WaitingApproval {
                div { class: "step-wait", role: "status", "Waiting for your approval" }
                if let Some(id) = approval {
                    span { class: "step-actions",
                        button {
                            class: "btn primary sm",
                            r#type: "button",
                            "aria-label": "Approve this step",
                            onclick: {
                                let id = id.clone();
                                move |_| session.write().decide(id.clone(), ApprovalDecision::Once)
                            },
                            "Approve"
                        }
                        button {
                            class: "btn danger sm",
                            r#type: "button",
                            "aria-label": "Deny this step",
                            onclick: move |_| session.write().decide(id.clone(), ApprovalDecision::Deny),
                            "Deny"
                        }
                    }
                }
            }
            if step.phase == StepPhase::Failed {
                if let Some(error) = step.error.clone() {
                    p { class: "step-error", role: "alert", "{error}" }
                }
                span { class: "step-actions",
                    match step.action {
                        StepAction::Retry => rsx! {
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                disabled: !can_retry || last_user.is_none(),
                                "aria-label": "Retry this step",
                                title: if can_retry { "Send your last message again" } else { "Wait until this reply finishes" },
                                onclick: {
                                    let text = last_user.clone().unwrap_or_default();
                                    move |_| {
                                        if !text.is_empty() {
                                            session.write().regenerate(text.clone());
                                        }
                                    }
                                },
                                "Retry"
                            }
                        },
                        StepAction::Keys => rsx! {
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                "aria-label": "Open AI providers",
                                onclick: move |_| session.write().open_section(Section::Providers),
                                "Open AI providers"
                            }
                        },
                        StepAction::Reconnect => rsx! {
                            button {
                                class: "btn ghost sm",
                                r#type: "button",
                                "aria-label": "Try the connection again",
                                onclick: move |_| session.write().retry_link(),
                                "Reconnect"
                            }
                        },
                        StepAction::None => rsx! {},
                    }
                    button {
                        class: "btn ghost sm",
                        r#type: "button",
                        disabled: !can_retry,
                        "aria-label": "Ask the bot to try another way",
                        title: if can_retry { "Ask the bot to change its approach once" } else { "Wait until this reply finishes" },
                        onclick: {
                            let text = serabot_desktop::activity::retry_another_way_message(&title);
                            move |_| session.write().regenerate(text.clone())
                        },
                        "Try another way"
                    }
                }
            }
            if has_body {
                details { class: "step-more",
                    summary { class: "step-more-summary", "Details" }
                    if let Some(input) = step.input_summary.clone() {
                        div { class: "step-block",
                            span { class: "step-k", "Input" }
                            p { class: "step-v", "{input}" }
                        }
                    }
                    for (index, result) in step.cards.iter().cloned().enumerate() {
                        StepResultBody { key: "{index}", session, result }
                    }
                    if step.cards.is_empty()
                        && let Some(summary) = step.result_summary.clone()
                    {
                        div { class: "step-block",
                            span { class: "step-k", "Result" }
                            p { class: "step-v", "{summary}" }
                        }
                    }
                    if let Some(detail) = step.detail.clone() {
                        pre { class: "step-thinking-text", "{detail}" }
                    }
                }
            }
        }
    }
}

/// Audio, image, file, table, link, or plain text for one step result.
#[component]
fn StepResultBody(mut session: Signal<Session>, result: StepResult) -> Element {
    let link = result
        .url
        .clone()
        .filter(|url| serabot_desktop::activity::safe_link_url(url));
    let link_label = result.title.clone().or_else(|| link.clone());
    let caption = match (result.voice.clone(), result.model.clone()) {
        (Some(voice), Some(model)) => Some(format!("{voice} · {model}")),
        (Some(voice), None) => Some(voice),
        (None, Some(model)) => Some(model),
        (None, None) => None,
    };
    rsx! {
        div { class: "step-block",
            match result.kind {
                ResultKind::Audio => rsx! {
                    span { class: "step-k", "Audio" }
                    if let Some(caption) = caption.clone() {
                        span { class: "step-v", "{caption}" }
                    }
                    if let Some(hash) = result.artifact.clone() {
                        crate::ui_files::InlineMedia {
                            session,
                            hash,
                            mime: result.mime.clone().unwrap_or_else(|| "audio/mpeg".into()),
                        }
                    } else if let Some(url) = result.url.clone().filter(|url| serabot_desktop::activity::safe_media_url(url)) {
                        audio {
                            class: "media-player",
                            controls: true,
                            preload: "metadata",
                            src: "{url}",
                            "aria-label": "Audio",
                        }
                    }
                },
                ResultKind::Image => rsx! {
                    span { class: "step-k", "Image" }
                    if let Some(url) = result.url.clone().filter(|url| serabot_desktop::activity::safe_media_url(url)) {
                        img { class: "step-preview", src: "{url}", alt: "Image from this step" }
                    } else if let Some(hash) = result.artifact.clone() {
                        button {
                            class: "btn ghost sm",
                            r#type: "button",
                            "aria-label": "Open the image",
                            onclick: move |_| session.write().open_artifact(hash.clone()),
                            "Open image"
                        }
                    }
                },
                ResultKind::File => rsx! {
                    FileResult { session, result: result.clone() }
                },
                ResultKind::Table => rsx! {
                    div { class: "md-table-wrap",
                        table {
                            if !result.columns.is_empty() {
                                thead {
                                    tr {
                                        for (index, column) in result.columns.iter().cloned().enumerate() {
                                            th { key: "{index}", "{column}" }
                                        }
                                    }
                                }
                            }
                            tbody {
                                for (row_index, row) in result.rows.iter().cloned().enumerate() {
                                    tr { key: "{row_index}",
                                        for (cell_index, cell) in row.iter().cloned().enumerate() {
                                            td { key: "{cell_index}", "{cell}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                ResultKind::Link => rsx! {
                    if let (Some(url), Some(label)) = (link.clone(), link_label.clone()) {
                        a {
                            class: "step-link",
                            href: "{url}",
                            target: "_blank",
                            rel: "noopener noreferrer",
                            "{label}"
                        }
                    } else if let Some(text) = result.text.clone() {
                        p { class: "step-v", "{text}" }
                    }
                },
                ResultKind::Text => rsx! {
                    if let Some(text) = result.text.clone() {
                        p { class: "step-v", "{text}" }
                    }
                },
            }
        }
    }
}

#[component]
fn FileResult(mut session: Signal<Session>, result: StepResult) -> Element {
    let name = result
        .name
        .clone()
        .or(result.title.clone())
        .unwrap_or_else(|| "File".into());
    let size = result.size.map(crate::ui_files::size_label);
    let open_hash = result.artifact.clone();
    let save_hash = result.artifact.clone();
    let link = result
        .artifact
        .is_none()
        .then(|| {
            result
                .url
                .clone()
                .filter(|url| serabot_desktop::activity::safe_link_url(url))
        })
        .flatten();
    let open_label = format!("Open {name}");
    let save_label = format!("Save {name}");
    rsx! {
        div { class: "step-file",
            span { class: "step-icon", "aria-hidden": "true",
                Icon { name: "paperclip", size: 16 }
            }
            div { class: "step-copy",
                span { class: "step-title", "{name}" }
                if let Some(size) = size {
                    span { class: "step-time", "{size}" }
                }
            }
            if let Some(hash) = open_hash {
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    "aria-label": "{open_label}",
                    onclick: move |_| session.write().open_artifact(hash.clone()),
                    "Open"
                }
            }
            if let Some(hash) = save_hash {
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    "aria-label": "{save_label}",
                    onclick: move |_| session.write().save_artifact_as(hash.clone()),
                    "Save"
                }
            }
            if let Some(url) = link {
                a {
                    class: "step-link",
                    href: "{url}",
                    target: "_blank",
                    rel: "noopener noreferrer",
                    "Open"
                }
            }
        }
    }
}

/// The goal and todo list of the chat. Collapsed to one line (goal and
/// "N of M done"); a click opens the checklist. The text is model-written and
/// rendered as plain text only.
#[component]
pub(super) fn PlanPanel(plan: serabot_desktop::chat_plan::ChatPlan) -> Element {
    use serabot_desktop::chat_plan::ItemStatus;
    let progress = plan.progress();
    let complete = plan.is_complete();
    let total = plan.items.len().max(1);
    let percent = plan.done() * 100 / total;
    rsx! {
        details { class: if complete { "plan-panel complete" } else { "plan-panel" },
            summary { class: "plan-summary", "aria-label": "{plan.goal}. {progress}",
                span { class: "plan-chevron", Icon { name: "chevron-right", size: 12 } }
                span { class: "plan-goal", title: "{plan.goal}", "{plan.goal}" }
                span { class: "plan-progress", "{progress}" }
                span { class: "plan-bar", "aria-hidden": "true",
                    span { class: "plan-bar-fill", style: "width: {percent}%" }
                }
            }
            ul { class: "plan-items", "aria-label": "Todo list",
                for (index, item) in plan.items.iter().enumerate() {
                    li {
                        key: "{index}",
                        class: match item.status {
                            ItemStatus::Done => "plan-item done",
                            ItemStatus::Doing => "plan-item doing",
                            ItemStatus::Pending => "plan-item",
                        },
                        span { class: "plan-mark",
                            match item.status {
                                ItemStatus::Done => rsx! { Icon { name: "check", size: 12 } },
                                ItemStatus::Doing => rsx! { span { class: "pill-dot live" } },
                                ItemStatus::Pending => rsx! { span { class: "plan-dot" } },
                            }
                        }
                        span { class: "plan-text", "{item.text}" }
                    }
                }
            }
        }
    }
}

/// First letter of a label, upper-cased, for avatar tiles.
pub(super) fn initial_of(label: &str) -> String {
    label
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "C".to_owned())
}

/// "specialist" becomes "Specialist" for the one-line row subtitle.
pub(super) fn capitalise_role(role: &str) -> String {
    let role = role.trim();
    let mut chars = role.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Bot".to_owned(),
    }
}

pub(super) enum RailItem {
    Header {
        key: String,
        title: String,
        count: usize,
        /// Set when the catalog has more bots than the user has ("N of M").
        total: Option<usize>,
        collapsed: bool,
    },
    Bot {
        id: String,
        label: String,
        role: String,
        /// One line under the name: the latest chat preview, else the role.
        subtitle: String,
        avatar: String,
        active: bool,
        enabled: bool,
        live: bool,
        unread: i64,
        pinned: bool,
        /// Chats beyond the primary one.
        extra_chats: usize,
    },
    /// Collapsible sub-header for the active bot's recent chats in the sidebar.
    RecentChatsToggle {
        key: String,
        count: usize,
        collapsed: bool,
    },
    /// One recent chat nested under the active bot in the sidebar.
    BotChatRow {
        id: String,
        title: String,
        primary: bool,
        active: bool,
        unread: i64,
        turns: u64,
        rel_time: String,
        full_stamp: String,
    },
    /// "All chats…" footer inside the active bot's sidebar sub-list.
    BotAllChats { bot_id: String, total: usize },
    /// "Add more bots", the quiet last row of the Bots group.
    AddBots,
    /// A quiet label inside the Bots group: Pinned, Recent, All bots (0.63).
    SubHeader { key: String, title: String },
    Thread {
        id: String,
        label: String,
        subtitle: String,
        depth: u8,
        active: bool,
        unread: i64,
        archived: bool,
        pinned: bool,
    },
}

/// The owner menu behind the sidebar's user chip: sections, theme and
/// disconnect live here so the rail stays a pure chat list.
#[component]
pub(super) fn UserMenu(session: Signal<Session>, toast: Signal<Option<(String, bool)>>) -> Element {
    let mut session = session;
    let mut toast = toast;
    let mut open = use_signal(|| false);
    let theme = session.read().theme;
    let offline = !session.read().state.connected;
    let (user_initial, user_label) = {
        let s = session.read();
        let label = s
            .state
            .user
            .as_ref()
            .map(|u| u.label())
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| "Owner".to_owned());
        let initial = initial_of(&label);
        let full = if offline {
            format!("{label} \u{b7} offline")
        } else {
            label
        };
        (initial, full)
    };
    rsx! {
        div { class: "menu-wrap rail-account",
            button {
                class: "rail-btn rail-avatar menu-trigger",
                title: "{user_label}",
                "data-tip": if offline { "Account (offline)" } else { "Account" },
                "aria-label": if offline { "Account menu, offline" } else { "Account menu" },
                "aria-haspopup": "menu",
                "aria-expanded": if open() { "true" } else { "false" },
                onclick: move |_| open.set(!open()),
                span { class: "avatar user", "{user_initial}" }
                // Nominal connection state is silent; only the exception
                // (offline) gets a surface.
                if offline {
                    span { class: "rail-badge rail-dot", title: "Offline" }
                }
            }
            if open() {
                div {
                    class: "rail-menu-scrim",
                    onclick: move |_| open.set(false),
                }
            }
            div {
                class: if open() { "menu rail-menu open" } else { "menu rail-menu" },
                onkeydown: move |event: KeyboardEvent| {
                    if event.key() == Key::Escape {
                        open.set(false);
                    }
                },
                div { class: "menu-label", "{user_label}" }
                button {
                    class: "menu-item",
                    onclick: move |_| {
                        open.set(false);
                        session.write().open_section(Section::Settings);
                    },
                    Icon { name: "settings", size: 16 }
                    "Settings"
                }
                button {
                    class: "menu-item",
                    onclick: move |_| {
                        open.set(false);
                        session.write().open_section(Section::Conversations);
                    },
                    Icon { name: "threads", size: 16 }
                    "All chats"
                }
                div { class: "menu-sep" }
                button {
                    class: "menu-item",
                    onclick: move |_| {
                        let next = theme.toggled();
                        session.write().set_theme(next);
                    },
                    Icon { name: if theme == Theme::Dark { "sun" } else { "moon" }, size: 16 }
                    if theme == Theme::Dark { "Switch to light" } else { "Switch to dark" }
                }
                button {
                    class: "menu-item danger",
                    onclick: move |_| {
                        open.set(false);
                        session.write().sign_out();
                        toast.set(Some(("Signing out…".into(), false)));
                    },
                    Icon { name: "x", size: 16 }
                    "Sign out"
                }
            }
        }
    }
}

/// The chat header: bot avatar, name and a one-line subtitle, the status
/// pill, the team stack and the Vault button. Only the chat shows it; every
/// other section carries its own large title.
#[component]
pub(super) fn Topbar(
    session: Signal<Session>,
    overlay: Signal<Overlay>,
    drawer_open: Signal<bool>,
    toast: Signal<Option<(String, bool)>>,
    undo: Signal<Option<String>>,
) -> Element {
    let mut header_menu = use_signal(|| Option::<String>::None);
    let header_rename = use_signal(|| Option::<(String, String)>::None);
    // The open chat's actions, same entries as its sidebar row.
    let header_kind = {
        let state = session.read();
        let conversation = state.conversation.clone();
        match state.conversation_bot(&conversation).as_deref() {
            _ if serabot_desktop::bot_chats::is_extra_chat_id(&conversation) => {
                Some(serabot_desktop::row_menu::RowKind::Thread { archived: false })
            }
            Some(bot) => state
                .state
                .listed_bots
                .iter()
                .find(|item| item.id == bot)
                .map(|item| serabot_desktop::row_menu::RowKind::Bot {
                    enabled: item.enabled,
                    removable: serabot_desktop::can_remove_bot(&item.id, &item.role),
                    needs_setup: !item.enabled && item.role != "orchestrator",
                }),
            None => state
                .state
                .conversations
                .iter()
                .find(|c| c.id == conversation)
                .map(|c| {
                    let archived = c.archived_at.is_some();
                    if c.id.starts_with("room:") {
                        serabot_desktop::row_menu::RowKind::Group { archived }
                    } else {
                        serabot_desktop::row_menu::RowKind::Thread { archived }
                    }
                }),
        }
    };
    let header_ids = {
        let state = session.read();
        let id = state.conversation.clone();
        let pin_id = id.strip_prefix("dir:").unwrap_or(&id).to_owned();
        let pinned = state.pins.contains(&pin_id);
        (id, pin_id, pinned)
    };
    let mut overlay = overlay;
    let mut drawer_open = drawer_open;
    let title = session.read().conversation_title();
    let active_bot = {
        let state = session.read();
        state.conversation_bot(&state.conversation)
    };
    let is_bot_chat = active_bot.is_some();
    let settings_open = session.read().bot_settings.open;
    let connected = session.read().state.connected;
    let (browser_active, browser_open) = {
        let state = session.read();
        (state.panel.session_active(), state.panel.open())
    };
    let task_status = session.read().state.task.as_ref().map(|task| task.status);
    let auto_approve = session.read().state.auto_approve;
    let auto_approve_confirming = session.read().auto_approve_confirming;
    let accepts_turns = session.read().conversation_accepts_turns();
    let (subtitle, avatar) = {
        let state = session.read();
        let summary = state
            .state
            .conversations
            .iter()
            .find(|conversation| conversation.id == state.conversation);
        let subtitle = match (&active_bot, summary) {
            (Some(bot), _) => state
                .state
                .listed_bots
                .iter()
                .find(|item| &item.id == bot)
                .map(|item| item.role.clone())
                .unwrap_or_else(|| "Bot".to_owned()),
            (None, Some(summary)) => state.conversation_subtitle(summary),
            (None, None) => "Your direct chat".to_owned(),
        };
        let avatar = match &active_bot {
            Some(bot) => state.bot_avatar(bot),
            None => initial_of(&title),
        };
        (subtitle, avatar)
    };
    // A chip only for what needs attention. "Working" shows as the live
    // status under the name; an idle bot says nothing.
    let status_pill = if !connected {
        Some(("pill danger", "offline"))
    } else if matches!(task_status, Some(TaskStatus::AwaitingApproval)) {
        Some(("pill warn", "awaiting approval"))
    } else {
        None
    };
    let mut find_open = use_context::<ChatFindOpen>().0;
    let can_search = session.read().state.messages.len() >= 2 || find_open();
    let team = {
        let state = session.read();
        let team_members = state
            .state
            .team
            .as_ref()
            .map(teams::member_ids)
            .unwrap_or_default();
        let source = if team_members.is_empty() {
            state
                .state
                .listed_bots
                .iter()
                .filter(|bot| bot.enabled)
                .map(|bot| bot.id.clone())
                .take(4)
                .collect::<Vec<_>>()
        } else {
            team_members
        };
        source
            .into_iter()
            .map(|id| (id.clone(), state.bot_avatar(&id)))
            .collect::<Vec<_>>()
    };
    // Who is working: the chat bot, or each room member. A queued or running
    // task covers the moment before the first step event arrives.
    let (header_act, header_act_kind, team_acts, team_kinds) = {
        let state = session.read();
        let now = Instant::now();
        let busy = matches!(task_status, Some(TaskStatus::Running | TaskStatus::Queued));
        let header = match &active_bot {
            Some(bot) => state
                .state
                .working
                .activity_of(bot, now)
                .or_else(|| busy.then_some(BotActivity::Working(None))),
            None => (busy
                || state
                    .state
                    .working
                    .conversation_working(&state.conversation, now))
            .then_some(BotActivity::Working(None)),
        };
        let header_act_kind = match &active_bot {
            Some(bot) => activity_kind_or(
                state.state.working.activity_kind_of(bot, now),
                header.as_ref(),
            ),
            None => activity_kind_or(
                state
                    .state
                    .working
                    .conversation_activity_kind(&state.conversation, now),
                header.as_ref(),
            ),
        };
        let members = team
            .iter()
            .map(|(id, _)| (id.clone(), state.state.working.activity_of(id, now)))
            .collect::<HashMap<_, _>>();
        let member_kinds = team
            .iter()
            .map(|(id, _)| (id.clone(), state.state.working.activity_kind_of(id, now)))
            .collect::<HashMap<_, _>>();
        (header, header_act_kind, members, member_kinds)
    };
    let header_label = header_act.as_ref().map(BotActivity::label);
    let header_attr = activity_attr(header_act_kind);
    rsx! {
        header { class: "topbar chat-header",
            button {
                class: "icon-btn drawer-toggle",
                title: "Show chats",
                "aria-label": "Show chats",
                onclick: move |_| drawer_open.set(true),
                Icon { name: "list", size: 16 }
            }
            span { class: "avatar-wrap", "data-activity": header_attr,
                span {
                    class: "avatar bot",
                    "data-activity": header_attr,
                    style: active_bot.as_deref().map(avatar_style).unwrap_or_else(|| avatar_style(&title)),
                    "{avatar}"
                }
            }
            div { class: "chat-header-copy",
                if header_rename().as_ref().is_some_and(|(edit, _)| edit == &header_ids.0) {
                    RenameField { session, toast, renaming: header_rename, id: header_ids.0.clone() }
                } else if let Some(bot) = active_bot.clone() {
                    ChatSwitcher { session, bot, title: title.clone() }
                } else {
                    div { class: "chat-switcher-triggers",
                        strong { "{title}" }
                        button {
                            class: "btn ghost sm chat-history-btn",
                            r#type: "button",
                            title: "Browse all conversations",
                            onclick: move |_| session.write().open_section(Section::Conversations),
                            Icon { name: "history", size: 14 }
                            span { "History" }
                        }
                    }
                }
                {
                    let branched_from = session
                        .read()
                        .state
                        .conversations
                        .iter()
                        .find(|c| c.id == header_ids.0)
                        .and_then(|c| c.branched_from.clone());
                    rsx! {
                        if let Some(parent_id) = branched_from {
                            button {
                                class: "btn ghost sm branch-crumb",
                                r#type: "button",
                                title: "Open parent conversation",
                                onclick: move |_| session.write().open_conversation(parent_id.clone()),
                                Icon { name: "git-branch", size: 12 }
                                span { "Branched" }
                            }
                        }
                    }
                }
                if let Some(text) = header_label {
                    span { class: "topbar-sub topbar-status", role: "status",
                        span { class: "status-dot", "aria-hidden": "true" }
                        "{text}"
                    }
                } else {
                    span { class: "topbar-sub", "{subtitle}" }
                }
            }
            if let Some((pill_class, pill_label)) = status_pill {
                span { class: "{pill_class}", role: "status", "{pill_label}" }
            }
            div { class: "chat-header-actions",
                // 0.63: the model picker lives here, out of the composer.
                if active_bot.is_some()
                    && (session.read().conversation.starts_with("dir:")
                        || session
                            .read()
                            .state
                            .conversations
                            .iter()
                            .find(|c| c.id == header_ids.0)
                            .is_some_and(|c| c.branched_from.is_some()))
                {
                    super::chat::HeaderModelChip { session }
                }
                // The member stack belongs to groups and rooms; in a one-to-one
                // chat it only repeated every enabled bot.
                if !is_bot_chat {
                  button {
                    class: "avatar-stack",
                    title: "Bots in this chat",
                    "aria-label": "Bots in this chat",
                    onclick: move |_| {
                        session.write().refresh_team();
                        overlay.set(Overlay::Team);
                    },
                    for (id, avatar) in team {
                        span {
                            key: "{id}",
                            class: "avatar-wrap sm",
                            "data-activity": activity_attr(team_kinds.get(&id).copied().unwrap_or_default()),
                            title: team_acts.get(&id).and_then(|a| a.as_ref()).map(BotActivity::label).unwrap_or_default(),
                            span {
                                class: "avatar sm bot",
                                "data-activity": activity_attr(team_kinds.get(&id).copied().unwrap_or_default()),
                                style: avatar_style(&id),
                                "{avatar}"
                            }
                        }
                    }
                }
                }
                if can_search {
                    button {
                        class: "icon-btn topbar-search",
                        r#type: "button",
                        title: "Search in conversation (Ctrl+F)",
                        "aria-label": "Search in conversation",
                        "aria-keyshortcuts": "Control+F",
                        "aria-pressed": if find_open() { "true" } else { "false" },
                        onclick: move |_| {
                            if find_open() {
                                find_open.set(false);
                            } else {
                                find_open.set(true);
                                let _ = dioxus::document::eval(
                                    "requestAnimationFrame(() => { const el = document.getElementById('chat-find-input'); if (el) el.focus(); })",
                                );
                            }
                        },
                        Icon { name: "search", size: 16 }
                    }
                }
                if can_search {
                    button {
                        class: "icon-btn",
                        title: "Copy conversation as Markdown",
                        "aria-label": "Copy conversation as Markdown",
                        onclick: move |_| {
                            if let Some(md) = session.read().conversation_markdown() {
                                let _ = dioxus::document::eval(&crate::ui_files::copy_script(&md));
                                toast.set(Some(("Copied conversation as Markdown.".into(), false)));
                            }
                        },
                        Icon { name: "copy", size: 16 }
                    }
                }
                button {
                    class: "icon-btn",
                    title: "Reload",
                    "aria-label": "Reload",
                    onclick: move |_| session.write().refresh(),
                    Icon { name: "refresh", size: 16 }
                }
                if accepts_turns && connected {
                    div { class: "yolo-wrap",
                        button {
                            class: if auto_approve { "btn sm yolo-btn active" } else { "btn ghost sm yolo-btn" },
                            title: "Auto-approve: when on, this chat's bots run actions that normally ask you first (sending email, uploading or deleting files) without waiting for your OK. Policy checks and the audit log still apply. Off by default; applies to this chat only.",
                            "aria-label": "Auto-approve in this chat",
                            "aria-pressed": if auto_approve { "true" } else { "false" },
                            onclick: move |_| session.write().request_auto_approve(!auto_approve),
                            Icon { name: "bolt", size: 15 }
                            span { class: "btn-label", "Auto-approve" }
                        }
                        if auto_approve_confirming && !auto_approve {
                            div { class: "yolo-confirm", role: "alertdialog", "aria-label": "Turn on Auto-approve?",
                                p { class: "yolo-confirm-text",
                                    "Auto-approve lets this chat's bots send email, upload and delete files without asking you first. Policy checks and the audit log still apply."
                                }
                                div { class: "yolo-confirm-actions",
                                    button {
                                        class: "btn ghost sm",
                                        r#type: "button",
                                        onclick: move |_| session.write().cancel_auto_approve(),
                                        "Cancel"
                                    }
                                    button {
                                        class: "btn primary sm",
                                        r#type: "button",
                                        onclick: move |_| session.write().confirm_auto_approve(),
                                        "Turn on"
                                    }
                                }
                            }
                        }
                    }
                }
                if browser_active {
                    button {
                        class: if browser_open { "btn sm watch-btn active" } else { "btn sm watch-btn" },
                        title: if browser_open { "Hide the browser panel" } else { "Watch the bot's browser live" },
                        "aria-label": "Watch browser",
                        "aria-pressed": if browser_open { "true" } else { "false" },
                        onclick: move |_| {
                            if browser_open {
                                session.write().panel.hide();
                            } else {
                                session.write().panel.show();
                            }
                        },
                        Icon { name: "globe", size: 15 }
                        span { class: "btn-label", "Watch browser" }
                    }
                }
                if let Some(kind) = header_kind.clone() {
                    div { class: "header-more",
                        button {
                            class: "icon-btn",
                            title: "More actions for this chat",
                            "aria-label": "More actions for this chat",
                            "aria-haspopup": "menu",
                            "aria-expanded": if header_menu().is_some() { "true" } else { "false" },
                            onclick: {
                                let id = header_ids.0.clone();
                                move |_| header_menu.set(Some(id.clone()))
                            },
                            Icon { name: "dots", size: 16 }
                        }
                        if header_menu().is_some() {
                            RowMenu {
                                session,
                                toast,
                                undo,
                                renaming: header_rename,
                                menu: header_menu,
                                id: header_ids.0.clone(),
                                pin_id: header_ids.1.clone(),
                                label: title.clone(),
                                kind,
                                pinned: header_ids.2,
                                header: true,
                            }
                        }
                    }
                }
                button {
                    class: if settings_open { "btn sm details-btn active" } else { "btn ghost sm details-btn" },
                    title: if is_bot_chat { "Change this bot's name, picture and abilities" } else { "Members and files" },
                    "aria-label": if is_bot_chat { "Bot settings" } else { "Chat settings" },
                    "aria-pressed": if settings_open { "true" } else { "false" },
                    onclick: move |_| {
                        if session.read().bot_settings.open {
                            session.write().close_bot_settings();
                        } else {
                            session.write().open_settings_for_conversation();
                        }
                    },
                    Icon { name: "panel", size: 15 }
                    span { class: "btn-label", if is_bot_chat { "Bot settings" } else { "Settings" } }
                }
            }
        }
    }
}
#[component]
pub(super) fn StatusBanner(session: Signal<Session>) -> Element {
    let error = session.read().state.error.clone();
    let unknown = session.read().state.unknown_outcome;
    let admin_error = session.read().admin_error.clone();
    let admin_notice = session.read().admin_notice.clone();
    let restart_pending = session.read().restart_pending;
    let restarting = session.read().restarting;
    let can_restart = session.read().can_admin();
    let task = session.read().state.task.as_ref().map(|task| {
        (
            task.status,
            task.status.label().to_owned(),
            task.bot.clone(),
            task.id.clone(),
        )
    });
    let error_view = error.map(|message| {
        rsx! {
            div { class: "banner err", role: "alert",
                span { class: "grow", "{message}" }
                button {
                    class: "btn icon ghost sm banner-close",
                    r#type: "button",
                    title: "Dismiss",
                    "aria-label": "Dismiss error",
                    onclick: move |_| session.write().state.error = None,
                    Icon { name: "x", size: 13 }
                }
            }
        }
    });
    let credential_view = session.read().credential_save_failed.then(|| {
        rsx! {
            div { class: "banner warn", role: "alert",
                span {
                    "Signed in for this run only. Windows Credential Manager would not save your session, so you will need to sign in again after SeraBot restarts. "
                }
                button {
                    class: "btn ghost sm",
                    onclick: move |_| session.write().retry_save_credentials(),
                    "Try saving again"
                }
            }
        }
    });
    let unknown_view = unknown.then(|| {
        rsx! {
            div { class: "banner warn",
                span { "A previous action has an unknown outcome. Refresh reads before acting again." }
            }
        }
    });
    // The task banner exists for actionable states only. A "Done" row pinned
    // above the conversation is nominal state rendered as chrome; the per-turn
    // status in the message list already says it. The UUID never leaves the
    // Inspector.
    let task_view = task
        .filter(|(status, _, _, _)| {
            matches!(status, TaskStatus::AwaitingApproval | TaskStatus::Failed)
        })
        .map(|(status, label, bot, _id)| {
            rsx! {
                div { class: if status == TaskStatus::Failed { "banner err" } else { "banner" },
                    span { class: "chip", "{label}" }
                    span { class: "tiny", "{bot}" }
                    if status == TaskStatus::AwaitingApproval {
                        button {
                            class: "btn ghost sm",
                            onclick: move |_| session.write().open_approval_conversation(),
                            "Review approvals"
                        }
                    }
                }
            }
        });
    let admin_error_view = admin_error.map(|message| {
        rsx! {
            div { class: "banner err", role: "alert",
                span { class: "grow", "{message}" }
                button {
                    class: "btn icon ghost sm banner-close",
                    r#type: "button",
                    title: "Dismiss",
                    "aria-label": "Dismiss notice",
                    onclick: move |_| session.write().admin_error = None,
                    Icon { name: "x", size: 13 }
                }
            }
        }
    });
    let admin_notice_view = admin_notice.map(|message| {
        rsx! {
            div { class: "banner",
                span { class: "grow", "{message}" }
                if restart_pending {
                    button {
                        class: "btn primary sm",
                        disabled: !can_restart,
                        onclick: move |_| session.write().request_restart(),
                        "Restart server and apply"
                    }
                }
                button {
                    class: "btn icon ghost sm banner-close",
                    r#type: "button",
                    title: "Dismiss",
                    "aria-label": "Dismiss notice",
                    onclick: move |_| session.write().admin_notice = None,
                    Icon { name: "x", size: 13 }
                }
            }
        }
    });
    let link_down = session.read().link_down && !restarting;
    let link_view = link_down.then(|| {
        rsx! {
            div { class: "banner warn", role: "status",
                span { "Can't reach SeraBot right now. Retrying…" }
                button {
                    class: "btn ghost sm",
                    onclick: move |_| session.write().retry_link(),
                    "Try again"
                }
            }
        }
    });
    let restarting_view = restarting.then(|| {
        rsx! {
            div { class: "banner warn",
                span { "The server is restarting. Reconnecting automatically…" }
                button {
                    class: "btn ghost sm",
                    onclick: move |_| session.write().connect_now(),
                    "Reconnect now"
                }
            }
        }
    });
    let events_reconnecting = {
        let s = session.read();
        s.events_seen && !s.events_active && !restarting && !link_down
    };
    let events_reconnecting_view = events_reconnecting.then(|| {
        rsx! {
            div { class: "banner warn", role: "status", "aria-live": "polite",
                span { class: "step-spin", "aria-hidden": "true" }
                span { class: "grow", "Live updates paused — reconnecting…" }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: move |_| session.write().reconnect_events_now(),
                    "Reconnect now"
                }
                button {
                    class: "btn ghost sm",
                    r#type: "button",
                    onclick: move |_| session.write().open_settings_section(SettingsSection::Logs),
                    "View logs"
                }
            }
        }
    });
    rsx! {
        {admin_error_view}
        {admin_notice_view}
        {restarting_view}
        {link_view}
        {events_reconnecting_view}
        {error_view}
        {credential_view}
        {unknown_view}
        {task_view}
    }
}

pub(super) fn format_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

#[component]
pub(super) fn SessionExpiryBanner(session: Signal<Session>) -> Element {
    let mut dismissed = use_signal(|| false);
    let warning = session.read().session_expires_soon();
    let Some(message) = warning else {
        return rsx! {};
    };
    if dismissed() {
        return rsx! {};
    }
    rsx! {
        div { class: "banner warn",
            span { "{message} Sign in again soon to avoid interruption." }
            div { class: "row",
                button {
                    r#type: "button",
                    class: "btn sm",
                    onclick: move |_| {
                        session.write().open_section(Section::Settings);
                    },
                    "Account settings"
                }
                button {
                    r#type: "button",
                    class: "btn ghost sm",
                    onclick: move |_| dismissed.set(true),
                    "Dismiss"
                }
            }
        }
    }
}

#[component]
pub(super) fn UpdateBanner(session: Signal<Session>) -> Element {
    let mut dismissed = use_signal(|| false);
    let (info, update_error) = {
        let s = session.read();
        (s.update.info.clone(), s.update.error.clone())
    };
    let Some(info) = info else {
        return rsx! {};
    };
    if dismissed() {
        return rsx! {};
    }
    let version = info.version.to_string();
    let size = format_size(info.size);
    let notes = info.notes.clone();
    let install = info.clone();
    rsx! {
        div { class: "banner",
            span { strong { "Update v{version} available" } span { class: "tiny", " · {size}" } }
            div { class: "row",
                button {
                    class: "btn primary sm",
                    onclick: move |_| {
                        let result = session.write().apply_update(&install);
                        match result {
                            Ok(()) => std::process::exit(0),
                            Err(error) => session.write().update.error = Some(error),
                        }
                    },
                    "Install and restart"
                }
                button {
                    class: "btn ghost sm",
                    onclick: move |_| dismissed.set(true),
                    "Later"
                }
            }
            if let Some(err) = update_error {
                p { class: "tiny error-text", role: "alert", "{err}" }
            }
            details {
                summary { "Release notes" }
                p { class: "tiny", "{notes}" }
            }
        }
    }
}

/// Moves the caret to the composer (after a suggestion fills it).
pub(super) fn focus_composer() {
    let _ = dioxus::document::eval("document.getElementById('composer-input')?.focus();");
}

#[cfg(test)]
mod tests {
    use super::capitalise_role;

    #[test]
    fn row_subtitles_capitalise_the_role_and_never_come_back_empty() {
        assert_eq!(capitalise_role("specialist"), "Specialist");
        assert_eq!(capitalise_role(" orchestrator "), "Orchestrator");
        assert_eq!(capitalise_role("élite"), "Élite");
        assert_eq!(capitalise_role(""), "Bot");
    }
}
