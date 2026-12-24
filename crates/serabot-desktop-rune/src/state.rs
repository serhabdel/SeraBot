use crate::{
    ApiError, Approval, AuthUser, BotDetail, BotSummary, Catalog, ConnectorStatus,
    ConnectorTestResult, ConversationSummary, CreatedBot, CreatedConversation, CreatedGroup,
    CreatedSkill, LibraryEntry, MemoryEntry, MemoryStatsView, Message, Onboarding, ProviderStatus,
    Role, Scope, Selection, ServerHealth, ShippedBot, SkillSummary, Task, Team, UsageReport,
    avatars::AvatarImage,
    worker::{OperationKind, Reply},
};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

/// How long the transcript skeleton may stay before it gives way to a
/// "Could not load" panel with a Retry button.
pub const HISTORY_STALL: Duration = Duration::from_secs(8);

/// Merge a server transcript with what is already on screen. Rows with the same
/// id are updated in place; optimistic `opt-*` user rows are paired by content.
pub fn merge_transcript(current: &[Message], incoming: Vec<Message>) -> Vec<Message> {
    if current.is_empty() {
        return incoming;
    }
    let known_ids: HashSet<&str> = current.iter().map(|row| row.id.as_str()).collect();
    let incoming_snapshot = incoming.clone();
    let mut used_opts = HashSet::new();
    let mut merged = Vec::with_capacity(incoming.len().max(current.len()));

    for inc in incoming {
        if let Some(cur) = current.iter().find(|row| row.id == inc.id) {
            merged.push(merge_transcript_row(cur, &inc));
            continue;
        }
        if let Some((idx, cur)) = current.iter().enumerate().find(|(i, row)| {
            row.id.starts_with("opt-") && !used_opts.contains(i) && pairs_optimistic(row, &inc)
        }) {
            used_opts.insert(idx);
            let mut paired = inc;
            // Preserve local attachment chips if the server transcript arrived
            // before the attachment rows were linked to the turn.
            if paired.attachments.is_empty() && !cur.attachments.is_empty() {
                paired.attachments = cur.attachments.clone();
            }
            merged.push(paired);
            continue;
        }
        merged.push(inc);
    }

    for (idx, cur) in current.iter().enumerate() {
        if cur.id.starts_with("opt-")
            && !used_opts.contains(&idx)
            && !merged.iter().any(|row| row.id == cur.id)
        {
            if is_stale_orphaned_opt(cur, &incoming_snapshot, &known_ids) {
                continue;
            }
            merged.push(cur.clone());
        }
    }

    merged
}

/// Whether an unpaired `opt-*` row is stale because the server already holds a
/// matching user message followed by a newer assistant reply (for instance after
/// a race where a prior poll matched the user message by id without pairing `opt-*`).
fn is_stale_orphaned_opt(opt: &Message, incoming: &[Message], known_ids: &HashSet<&str>) -> bool {
    let Some(user_pos) = incoming
        .iter()
        .rposition(|row| row.role == Role::User && pairs_optimistic(opt, row))
    else {
        return false;
    };
    incoming[user_pos + 1..]
        .iter()
        .any(|row| row.role != Role::User && !known_ids.contains(row.id.as_str()))
}

/// Rows the reader paged in before the first row of a fresh newest page:
/// everything in `current` ahead of the first row the server page also has.
/// Optimistic rows never count.
fn older_rows_kept(current: &[Message], incoming: &[Message]) -> Vec<Message> {
    let ids: HashSet<&str> = incoming.iter().map(|row| row.id.as_str()).collect();
    match current.iter().position(|row| ids.contains(row.id.as_str())) {
        Some(index) => current[..index]
            .iter()
            .filter(|row| !row.id.starts_with("opt-"))
            .cloned()
            .collect(),
        None => Vec::new(),
    }
}

fn transcript_row_equal(a: &Message, b: &Message) -> bool {
    a.id == b.id
        && a.role == b.role
        && a.content == b.content
        && a.created_at == b.created_at
        && a.bot == b.bot
        && a.name == b.name
        && a.limit_reached == b.limit_reached
        && a.attachments == b.attachments
}

fn pairs_optimistic(local: &Message, server: &Message) -> bool {
    if local.role != server.role || local.role != Role::User {
        return false;
    }
    let local_trimmed = local.content.trim();
    let server_trimmed = server.content.trim();
    let content_matches = local_trimmed == server_trimmed
        || (local_trimmed.is_empty()
            && !local.attachments.is_empty()
            && server_trimmed == "Please review the attached file(s).");
    if !content_matches {
        return false;
    }
    // Pair even if an older server / race initially omitted attachment chips on
    // the user row (`server.attachments` is temporarily empty).
    local.attachments.len() == server.attachments.len() || server.attachments.is_empty()
}

/// Combine one server row with what is already on screen. Assistant rows keep
/// the longer body when a stale history response would shorten streaming text.
fn merge_transcript_row(cur: &Message, inc: &Message) -> Message {
    if transcript_row_equal(cur, inc) {
        return cur.clone();
    }
    let mut row = if assistant_content_regressed(cur, inc) {
        let mut kept = inc.clone();
        kept.content = cur.content.clone();
        kept
    } else {
        inc.clone()
    };
    if inc.limit_reached {
        row.limit_reached = true;
    }
    if inc.attachments.len() > row.attachments.len() {
        row.attachments = inc.attachments.clone();
    }
    row
}

fn assistant_content_regressed(cur: &Message, inc: &Message) -> bool {
    cur.id == inc.id
        && cur.role == inc.role
        && cur.role == Role::Assistant
        && cur.content.chars().count() > inc.content.chars().count()
}

pub struct State {
    pub scope: Scope,
    pub connected: bool,
    /// The signed-in user from `GET /v1/me`; absent on an older server.
    pub user: Option<AuthUser>,
    pub version: String,
    pub audio_enabled: Option<bool>,
    pub audio_transcription_model: Option<String>,
    /// Latest voice/OCR readiness from the server, applied to the session's
    /// editable draft once.
    #[allow(dead_code)]
    pub voice: Option<crate::api::VoiceSettings>,
    pub audio_understanding_model: Option<String>,
    pub firecrawl_enabled: Option<bool>,
    pub telegram_enabled: Option<bool>,
    pub catalog_fetch: Option<bool>,
    pub bot_chat_binding: Option<bool>,
    pub bot_profiles: Option<bool>,
    pub conversation_titles: Option<bool>,
    pub catalog: Option<Catalog>,
    pub draft: Selection,
    pub messages: Vec<Message>,
    /// Chat cards of the open conversation (0.23), oldest first.
    pub cards: Vec<crate::ChatCard>,
    /// Pinned messages of the open conversation (0.74.39), oldest pin first.
    pub pins: Vec<crate::api::PinEntry>,
    pub history_loaded: bool,
    /// The first transcript read failed or stalled. Unlike `error` it is not
    /// cleared by unrelated replies: only a transcript (or a retry) ends it.
    pub history_failed: bool,
    /// When this conversation began waiting for its transcript.
    pub history_started: Option<Instant>,
    /// Older messages exist beyond the oldest row shown ("Load earlier").
    pub has_more_history: bool,
    pub older_loading: bool,
    pub older_error: Option<String>,
    /// The last cards read failed; the cards on screen may be stale.
    pub cards_degraded: bool,
    pub task: Option<Task>,
    /// True once the user clicked Stop and the server has not yet finished halting.
    pub stopping: bool,
    /// Live steps of the latest turn, from the event stream.
    pub activity: crate::activity::Activity,
    /// Per-turn steps and memories of the open conversation (0.61).
    pub turns: crate::turn_trace::TurnLedger,
    /// The library of the bot whose panel is open (0.63).
    pub bot_library: Option<crate::bot_library::BotLibrary>,
    pub bot_library_loading: bool,
    /// Which bots are working now (rail, header and room rings).
    pub working: crate::working::WorkingBots,
    pub approvals: Vec<Approval>,
    pub approvals_loaded: bool,
    pub standing_grants: crate::standing_grants::StandingGrantsSnapshot,
    pub standing_grants_loaded: bool,
    pub jobs_reliability: crate::jobs_reliability::JobsReliabilitySnapshot,
    pub jobs_reliability_loaded: bool,
    pub conversations: Vec<ConversationSummary>,
    pub conversations_loaded: bool,
    /// Archived threads, loaded only when the rail expands the group.
    pub archived: Vec<ConversationSummary>,
    pub archived_loaded: bool,
    pub memories: Vec<MemoryEntry>,
    pub memories_loaded: bool,
    /// Personal tasks of the Tasks tab (0.25.0), owner-scoped.
    pub tasks: Vec<crate::api::TaskEntry>,
    pub tasks_loaded: bool,
    pub task_prefs: Option<crate::api::TaskPrefs>,
    pub task_sync: Option<crate::api::TaskSyncStatus>,
    pub task_events: Vec<crate::api::TaskEvent>,
    pub task_calendar_warnings: Vec<crate::api::TaskCalendarWarning>,
    /// Header counts for the Memory page; `None` until fetched or after a change.
    pub memory_stats: Option<MemoryStatsView>,
    pub providers: Vec<ProviderStatus>,
    pub providers_loaded: bool,
    pub connectors: Vec<ConnectorStatus>,
    pub connectors_loaded: bool,
    /// Latest "Test" result per connector id; cleared on disconnect.
    pub connector_tests: std::collections::BTreeMap<String, ConnectorTestResult>,
    /// Latest provider Test result per provider id.
    pub provider_tests: std::collections::BTreeMap<String, crate::api::ProviderTest>,
    /// Latest Test result per account, keyed `provider/account`.
    pub account_tests: std::collections::BTreeMap<String, crate::api::ProviderTest>,
    /// The open conversation's route switches, newest first.
    pub route_events: Vec<crate::api::RouteSwitch>,
    /// The open conversation's bot's chain (route, fallbacks, policy).
    pub route_chain: Option<Box<crate::api::RouteView>>,
    /// The route events were read for the open conversation.
    pub route_events_loaded: bool,
    /// They were asked for in this conversation (so a failed read is not
    /// repeated on every tick).
    pub route_events_asked: bool,
    /// A switch was recorded since: read them again.
    pub route_events_stale: bool,
    /// The open conversation's subagent runs, holds and wait rows (v0.50).
    /// Conversation-scoped: a new scope starts with an empty board.
    pub runs: crate::runs::RunBoard,
    /// Provider id and device code of the last finished sign-in step.
    pub oauth_result: Option<(String, Option<String>)>,
    /// Team of the open room conversation. Conversation-scoped: it is cleared
    /// whenever the conversation changes or the session disconnects.
    pub team: Option<Team>,
    pub team_loaded: bool,
    pub team_loading: bool,
    pub team_error: Option<String>,
    /// Artifact library of the open conversation, conversation-scoped.
    pub library: Vec<LibraryEntry>,
    pub library_loaded: bool,
    pub library_loading: bool,
    pub library_error: Option<String>,
    /// Background media jobs of the open conversation (0.24), conversation-scoped.
    pub media_jobs: Vec<crate::api::MediaJob>,
    /// The Logs tab (0.28.0): the latest read of `GET /v1/logs`.
    pub logs: Vec<crate::logs::LogEntry>,
    pub logs_loaded: bool,
    /// False once the server answers 404 on `/v1/logs`: the tab then says the
    /// route is not available instead of retrying forever.
    pub logs_supported: bool,
    /// Plain error message when `/v1/logs` fails (for example 403 for non-admins).
    pub logs_error: Option<String>,
    /// The Workflows tab (0.29.0): latest visibility bundle.
    pub workflows: crate::workflows::WorkflowsSnapshot,
    pub workflows_loaded: bool,
    pub workflows_error: Option<String>,
    /// Server-rendered artifact previews by hash (0.28.0). `None` values mean
    /// "no preview; use download/open". A hash has at most one read in flight,
    /// tracked by the session.
    pub doc_previews: BTreeMap<String, Option<crate::preview::ArtifactPreview>>,
    /// Right sidebar visual preview dock state (0.44.0).
    pub preview_dock_hash: Option<String>,
    pub preview_dock_wide: bool,
    pub preview_dock_page: usize,
    pub preview_dock_zoom: u16,
    pub preview_dock_text_mode: bool,
    /// Media files already read back for inline players (capped, 0.24).
    pub media_previews: crate::media_view::PreviewCache,
    /// The owner's per-turn work limits (0.24), once read or saved.
    pub turn_limits: Option<crate::api::TurnLimitsView>,
    pub turn_limits_error: Option<String>,
    pub memory_settings: Option<crate::api::MemorySettingsView>,
    pub memory_settings_error: Option<String>,
    /// Goal and todo list of the open conversation, conversation-scoped.
    pub plan: Option<crate::chat_plan::ChatPlan>,
    /// The owner's auto-approve switch for the open conversation. Defaults
    /// to off and is only ever set from a server reply.
    pub auto_approve: bool,
    /// Last transcript of a recorded note. Untrusted model output: it is a
    /// draft for the owner, never a sent message.
    pub transcript: Option<String>,
    pub transcript_error: Option<String>,
    pub transcript_loading: bool,
    /// A failed send, shown in the chat instead of a raw error banner.
    pub chat_failure: Option<crate::chat_failure::ChatFailure>,
    /// Counts failed sends. A dismissed banner is keyed by (message, attempt),
    /// so the same sentence on the next attempt is shown again.
    pub failure_attempt: u64,
    /// Text from a send that did not land, or whose outcome is unknown.
    /// Putting it back fills the composer; it is never sent by itself.
    pub held_draft: Option<String>,
    pub created_bot: Option<CreatedBot>,
    pub created_conversation: Option<CreatedConversation>,
    /// The Marketplace catalog with this user's state (owner-scoped).
    pub marketplace: Vec<crate::marketplace::PluginSummary>,
    pub marketplace_loaded: bool,
    /// A server without the marketplace routes (404): the screen says so.
    pub marketplace_unavailable: bool,
    pub marketplace_error: Option<String>,
    /// The open plugin page.
    pub marketplace_detail: Option<crate::marketplace::PluginDetail>,
    /// Each bot's chats (owner-scoped, kept across conversation switches).
    pub bot_chats: BTreeMap<String, crate::bot_chats::BotChatList>,
    /// Bots whose chat list has been read at least once.
    pub bot_chats_loaded: std::collections::BTreeSet<String>,
    /// A chat the owner just started: `(bot, chat id, carried_from)`. The
    /// session opens it and clears this.
    pub created_bot_chat: Option<(String, String, Option<String>)>,
    pub created_skill: Option<CreatedSkill>,
    pub created_group: Option<CreatedGroup>,
    /// The bot onboarding interview, owner-scoped like the bot list.
    pub onboarding: Option<Onboarding>,
    /// Fetched avatars by `AvatarTarget::key`. Owner-scoped.
    pub avatars: BTreeMap<String, AvatarImage>,
    pub listed_skills: Vec<SkillSummary>,
    pub skills_loaded: bool,
    pub listed_bots: Vec<BotSummary>,
    pub bots_loaded: bool,
    /// Shipped templates for "Meet your team", owner-scoped like the bot list.
    pub shipped_bots: Vec<ShippedBot>,
    pub shipped_loaded: bool,
    /// The shipped bot being added right now; one write at a time.
    pub shipped_installing: Option<String>,
    /// Error text for the "Meet your team" sheet, kept out of the global banner.
    pub shipped_error: Option<String>,
    /// Cached `GET /v1/bots/{id}` records, keyed by bot id. Owner-scoped:
    /// they survive conversation switches and are cleared on disconnect.
    pub bot_details: BTreeMap<String, BotDetail>,
    /// Latest `GET /v1/usage` report. Owner-scoped like the bot details.
    pub usage: Option<UsageReport>,
    /// Latest GET /v1/admin/status (admin only). Cleared on disconnect.
    pub server_health: Option<ServerHealth>,
    pub error: Option<String>,
    pub unknown_outcome: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            scope: Scope {
                epoch: 0,
                conversation: "windows-owner".into(),
            },
            connected: false,
            user: None,
            version: String::new(),
            audio_enabled: None,
            audio_transcription_model: None,
            audio_understanding_model: None,
            voice: None,
            firecrawl_enabled: None,
            telegram_enabled: None,
            catalog_fetch: None,
            bot_chat_binding: None,
            bot_profiles: None,
            conversation_titles: None,
            catalog: None,
            draft: Selection::default(),
            messages: Vec::new(),
            cards: Vec::new(),
            pins: Vec::new(),
            history_loaded: false,
            history_failed: false,
            history_started: None,
            has_more_history: false,
            older_loading: false,
            older_error: None,
            cards_degraded: false,
            task: None,
            stopping: false,
            activity: Default::default(),
            turns: Default::default(),
            bot_library: None,
            bot_library_loading: false,
            working: Default::default(),
            approvals: Vec::new(),
            approvals_loaded: false,
            standing_grants: crate::standing_grants::StandingGrantsSnapshot::default(),
            standing_grants_loaded: false,
            jobs_reliability: crate::jobs_reliability::JobsReliabilitySnapshot::default(),
            jobs_reliability_loaded: false,
            conversations: Vec::new(),
            conversations_loaded: false,
            archived: Vec::new(),
            archived_loaded: false,
            memories: Vec::new(),
            memories_loaded: false,
            tasks: Vec::new(),
            tasks_loaded: false,
            task_prefs: None,
            task_sync: None,
            task_events: Vec::new(),
            task_calendar_warnings: Vec::new(),
            memory_stats: None,
            providers: Vec::new(),
            providers_loaded: false,
            connectors: Vec::new(),
            connectors_loaded: false,
            connector_tests: std::collections::BTreeMap::new(),
            provider_tests: std::collections::BTreeMap::new(),
            account_tests: std::collections::BTreeMap::new(),
            route_events: Vec::new(),
            route_chain: None,
            route_events_loaded: false,
            route_events_asked: false,
            route_events_stale: false,
            runs: crate::runs::RunBoard::default(),
            oauth_result: None,
            team: None,
            team_loaded: false,
            team_loading: false,
            team_error: None,
            library: Vec::new(),
            library_loaded: false,
            library_loading: false,
            library_error: None,
            media_jobs: Vec::new(),
            logs: Vec::new(),
            logs_loaded: false,
            logs_supported: true,
            logs_error: None,
            workflows: crate::workflows::WorkflowsSnapshot::default(),
            workflows_loaded: false,
            workflows_error: None,
            doc_previews: BTreeMap::new(),
            preview_dock_hash: None,
            preview_dock_wide: false,
            preview_dock_page: 0,
            preview_dock_zoom: 100,
            preview_dock_text_mode: false,
            media_previews: crate::media_view::PreviewCache::default(),
            turn_limits: None,
            turn_limits_error: None,
            memory_settings: None,
            memory_settings_error: None,
            plan: None,
            auto_approve: false,
            transcript: None,
            transcript_error: None,
            transcript_loading: false,
            chat_failure: None,
            failure_attempt: 0,
            held_draft: None,
            created_bot: None,
            created_conversation: None,
            marketplace: Vec::new(),
            marketplace_loaded: false,
            marketplace_unavailable: false,
            marketplace_error: None,
            marketplace_detail: None,
            bot_chats: BTreeMap::new(),
            bot_chats_loaded: std::collections::BTreeSet::new(),
            created_bot_chat: None,
            created_skill: None,
            created_group: None,
            onboarding: None,
            avatars: BTreeMap::new(),
            listed_skills: Vec::new(),
            skills_loaded: false,
            listed_bots: Vec::new(),
            bots_loaded: false,
            shipped_bots: Vec::new(),
            shipped_loaded: false,
            shipped_installing: None,
            shipped_error: None,
            bot_details: BTreeMap::new(),
            usage: None,
            server_health: None,
            error: None,
            unknown_outcome: false,
        }
    }
}

impl State {
    pub fn new_scope(&mut self, conversation: String, connected: bool) {
        let epoch = self.scope.epoch.wrapping_add(1);
        let user = std::mem::take(&mut self.user);
        let version = std::mem::take(&mut self.version);
        let audio_enabled = self.audio_enabled;
        let audio_transcription_model = std::mem::take(&mut self.audio_transcription_model);
        let audio_understanding_model = std::mem::take(&mut self.audio_understanding_model);
        let firecrawl_enabled = self.firecrawl_enabled;
        let telegram_enabled = self.telegram_enabled;
        let catalog_fetch = self.catalog_fetch;
        let bot_chat_binding = self.bot_chat_binding;
        let bot_profiles = self.bot_profiles;
        let conversation_titles = self.conversation_titles;
        let created_bot = std::mem::take(&mut self.created_bot);
        let created_conversation = std::mem::take(&mut self.created_conversation);
        let marketplace = std::mem::take(&mut self.marketplace);
        let marketplace_loaded = self.marketplace_loaded;
        let marketplace_unavailable = self.marketplace_unavailable;
        let marketplace_error = std::mem::take(&mut self.marketplace_error);
        let marketplace_detail = std::mem::take(&mut self.marketplace_detail);
        let bot_chats = std::mem::take(&mut self.bot_chats);
        let bot_chats_loaded = std::mem::take(&mut self.bot_chats_loaded);
        let created_bot_chat = std::mem::take(&mut self.created_bot_chat);
        let created_skill = std::mem::take(&mut self.created_skill);
        let created_group = std::mem::take(&mut self.created_group);
        let onboarding = std::mem::take(&mut self.onboarding);
        let avatars = std::mem::take(&mut self.avatars);
        let listed_skills = std::mem::take(&mut self.listed_skills);
        let skills_loaded = self.skills_loaded;
        let listed_bots = std::mem::take(&mut self.listed_bots);
        let bots_loaded = self.bots_loaded;
        let shipped_bots = std::mem::take(&mut self.shipped_bots);
        let shipped_loaded = self.shipped_loaded;
        let bot_details = std::mem::take(&mut self.bot_details);
        let usage = std::mem::take(&mut self.usage);
        let server_health = std::mem::take(&mut self.server_health);
        // Directory data is owner-scoped but not conversation-scoped.
        let conversations = std::mem::take(&mut self.conversations);
        let conversations_loaded = self.conversations_loaded;
        let memories = std::mem::take(&mut self.memories);
        let memories_loaded = self.memories_loaded;
        let tasks = std::mem::take(&mut self.tasks);
        let tasks_loaded = self.tasks_loaded;
        let task_prefs = std::mem::take(&mut self.task_prefs);
        let task_sync = std::mem::take(&mut self.task_sync);
        let task_events = std::mem::take(&mut self.task_events);
        let task_calendar_warnings = std::mem::take(&mut self.task_calendar_warnings);
        let providers = std::mem::take(&mut self.providers);
        let providers_loaded = self.providers_loaded;
        let connectors = std::mem::take(&mut self.connectors);
        let connectors_loaded = self.connectors_loaded;
        let connector_tests = std::mem::take(&mut self.connector_tests);
        let provider_tests = std::mem::take(&mut self.provider_tests);
        let account_tests = std::mem::take(&mut self.account_tests);
        *self = Self {
            scope: Scope {
                epoch,
                conversation,
            },
            connected,
            user,
            version,
            audio_enabled,
            audio_transcription_model,
            audio_understanding_model,
            firecrawl_enabled,
            telegram_enabled,
            catalog_fetch,
            bot_chat_binding,
            bot_profiles,
            conversation_titles,
            created_bot,
            created_conversation,
            marketplace,
            marketplace_loaded,
            marketplace_unavailable,
            marketplace_error,
            marketplace_detail,
            bot_chats,
            bot_chats_loaded,
            created_bot_chat,
            created_skill,
            created_group,
            onboarding,
            avatars,
            listed_skills,
            skills_loaded,
            listed_bots,
            bots_loaded,
            shipped_bots,
            shipped_loaded,
            bot_details,
            usage,
            server_health,
            conversations,
            conversations_loaded,
            memories,
            memories_loaded,
            tasks,
            tasks_loaded,
            task_prefs,
            task_sync,
            task_events,
            task_calendar_warnings,
            providers,
            providers_loaded,
            connectors,
            connectors_loaded,
            connector_tests,
            provider_tests,
            account_tests,
            ..Self::default()
        };
        if connected {
            self.history_started = Some(Instant::now());
        }
    }

    pub fn disconnect(&mut self) {
        self.new_scope(self.scope.conversation.clone(), false);
        self.user = None;
        self.created_bot = None;
        self.created_conversation = None;
        self.created_skill = None;
        self.created_group = None;
        self.onboarding = None;
        self.avatars.clear();
        self.listed_skills.clear();
        self.skills_loaded = false;
        self.listed_bots.clear();
        self.bots_loaded = false;
        self.shipped_bots.clear();
        self.shipped_loaded = false;
        self.bot_details.clear();
        self.usage = None;
        self.server_health = None;
        self.conversations.clear();
        self.conversations_loaded = false;
        self.archived.clear();
        self.archived_loaded = false;
        self.memories.clear();
        self.memories_loaded = false;
        self.tasks.clear();
        self.tasks_loaded = false;
        self.task_prefs = None;
        self.task_sync = None;
        self.task_events.clear();
        self.task_calendar_warnings.clear();
        self.providers.clear();
        self.providers_loaded = false;
        self.connectors.clear();
        self.connectors_loaded = false;
        self.connector_tests.clear();
        self.provider_tests.clear();
        self.account_tests.clear();
    }

    /// Zero the badge of one conversation, e.g. the one just opened.
    pub fn clear_unread(&mut self, conversation: &str) {
        if let Some(row) = self
            .conversations
            .iter_mut()
            .find(|row| row.id == conversation)
        {
            row.unread_count = 0;
        }
    }

    /// Track how long the transcript has been awaited. Past `HISTORY_STALL`
    /// the load counts as failed, so the chat can offer Retry instead of an
    /// endless skeleton. Returns whether the state changed.
    pub fn note_history_wait(&mut self, now: Instant) -> bool {
        if !self.connected || self.history_loaded {
            self.history_started = None;
            return false;
        }
        let started = *self.history_started.get_or_insert(now);
        if !self.history_failed && now.saturating_duration_since(started) >= HISTORY_STALL {
            self.history_failed = true;
            return true;
        }
        false
    }

    /// Back to the skeleton for another attempt (the Retry button).
    pub fn begin_history_retry(&mut self, now: Instant) {
        self.history_failed = false;
        self.history_started = Some(now);
    }

    pub fn can_send(&self) -> bool {
        self.connected
            && self.history_loaded
            && !self.unknown_outcome
            && self.task.as_ref().is_none_or(|task| task.status.terminal())
            && self.catalog.as_ref().is_some_and(|catalog| {
                catalog.selection == self.draft && catalog.allows(&catalog.selection)
            })
    }

    pub fn receive(&mut self, scope: &Scope, reply: Reply) -> bool {
        if !self.scope.accepts(scope) {
            return false;
        }
        match reply {
            Reply::Health(health) => {
                self.connected = health.ok;
                self.version = health.version;
                self.audio_enabled = health.audio_enabled;
                self.audio_transcription_model = health.audio_transcription_model;
                self.audio_understanding_model = health.audio_understanding_model;
                self.firecrawl_enabled = health.firecrawl_enabled;
                self.telegram_enabled = health.telegram_enabled;
                self.catalog_fetch = health.catalog_fetch;
                self.bot_chat_binding = health.bot_chat_binding;
                self.bot_profiles = health.bot_profiles;
                self.conversation_titles = health.conversation_titles;
                if !health.ok {
                    self.error = Some("Server is not ready. Retry the connection read.".into());
                }
            }
            Reply::Me(user) => self.user = Some(user),
            Reply::Catalog(catalog) => {
                self.draft = catalog.selection.clone();
                self.catalog = Some(catalog);
            }
            Reply::History(history) => {
                let older = older_rows_kept(&self.messages, &history.messages);
                let mut merged = merge_transcript(&self.messages, history.messages);
                if !older.is_empty() {
                    // Pages the reader loaded stay in front of the newest page.
                    let mut rows = older;
                    rows.append(&mut merged);
                    merged = rows;
                } else {
                    self.has_more_history = history.has_more;
                }
                self.messages = merged;
                if !history.cards_degraded {
                    self.cards = history.cards;
                }
                self.cards_degraded = history.cards_degraded;
                self.history_loaded = true;
                self.history_failed = false;
                self.history_started = None;
                // Fetching the transcript marks the thread read on the server;
                // the badge clears locally at the same moment.
                if let Some(conversation) = self
                    .conversations
                    .iter_mut()
                    .find(|conversation| conversation.id == self.scope.conversation)
                {
                    conversation.unread_count = 0;
                }
            }
            Reply::HistoryOlder(page) => {
                let known: HashSet<&str> =
                    self.messages.iter().map(|row| row.id.as_str()).collect();
                let mut rows: Vec<Message> = page
                    .messages
                    .into_iter()
                    .filter(|row| !known.contains(row.id.as_str()))
                    .collect();
                rows.append(&mut self.messages);
                self.messages = rows;
                self.has_more_history = page.has_more;
                self.older_loading = false;
                self.older_error = None;
            }
            Reply::Selection(selection) => {
                self.draft = selection.clone();
                if let Some(catalog) = &mut self.catalog {
                    catalog.selection = selection;
                }
            }
            Reply::Task(task) => {
                if task.status.terminal() {
                    self.stopping = false;
                }
                self.task = Some(task);
            }
            Reply::Approvals(approvals) => {
                self.approvals = approvals;
                self.approvals_loaded = true;
            }
            Reply::StandingGrants(snapshot) => {
                self.standing_grants = snapshot;
                self.standing_grants_loaded = true;
            }
            Reply::StandingGrantRevoked => {}
            Reply::JobsReliability(snapshot) => {
                self.jobs_reliability = snapshot;
                self.jobs_reliability_loaded = true;
            }
            Reply::Decided => {}
            Reply::CreatedBot(bot) => self.created_bot = Some(bot),
            Reply::CreatedConversation(node) => self.created_conversation = Some(node),
            Reply::CreatedSkill(skill) => self.created_skill = Some(skill),
            Reply::MarketplacePlugins(plugins) => {
                self.marketplace = plugins;
                self.marketplace_loaded = true;
                self.marketplace_unavailable = false;
                self.marketplace_error = None;
            }
            Reply::MarketplaceDetail(detail) => {
                self.marketplace_detail = Some(*detail);
                self.marketplace_error = None;
            }
            Reply::MarketplaceChanged {
                slug,
                plugins,
                detail,
            } => {
                self.marketplace = plugins;
                self.marketplace_loaded = true;
                self.marketplace_unavailable = false;
                self.marketplace_error = None;
                if let Some(detail) = detail {
                    self.marketplace_detail = Some(*detail);
                } else if self
                    .marketplace_detail
                    .as_ref()
                    .is_some_and(|page| page.plugin.slug == slug)
                {
                    // The page could not be re-read. Drop the stale copy so
                    // its buttons don't describe a state the server didn't
                    // confirm. The session says so.
                    self.marketplace_detail = None;
                }
            }
            Reply::BotChats(list) => {
                self.bot_chats_loaded.insert(list.bot.clone());
                self.bot_chats.insert(list.bot.clone(), list);
            }
            Reply::BotChatCreated { bot, created } => {
                let carried = created.carried_from.clone();
                self.created_bot_chat = Some((bot.clone(), created.chat.id.clone(), carried));
                // Keep the new chat even when the bot's list was never read:
                // without it the chat could not be tied back to its bot.
                let list = self.bot_chats.entry(bot.clone()).or_insert_with(|| {
                    crate::bot_chats::BotChatList {
                        bot: bot.clone(),
                        refresh_every_turns: crate::bot_chats::DEFAULT_REFRESH_TURNS,
                        chats: Vec::new(),
                    }
                });
                if !list.chats.iter().any(|chat| chat.id == created.chat.id) {
                    list.chats.push(created.chat);
                }
                self.bot_chats_loaded.insert(bot);
            }
            Reply::BotRefreshSet(settings) => {
                if let Some(list) = self.bot_chats.get_mut(&settings.bot) {
                    list.refresh_every_turns = settings.refresh_every_turns;
                }
            }
            Reply::Skills(skills) => {
                self.listed_skills = skills;
                self.skills_loaded = true;
            }
            Reply::Bots(bots) => {
                self.listed_bots = bots;
                self.bots_loaded = true;
            }
            Reply::ShippedBots(bots) => {
                self.shipped_bots = bots;
                self.shipped_loaded = true;
                self.shipped_error = None;
            }
            Reply::ShippedBotInstalled(name) => {
                self.shipped_installing = None;
                self.shipped_error = None;
                if let Some(bot) = self.shipped_bots.iter_mut().find(|bot| bot.id == name) {
                    bot.installed = true;
                }
            }
            Reply::BotDetail(detail) => {
                self.bot_details.insert(detail.id.clone(), detail);
            }
            Reply::Usage(report) => {
                self.usage = Some(report);
            }
            Reply::ServerHealth(status) => {
                self.server_health = Some(status);
            }
            Reply::Conversations(page) => {
                self.conversations = page.conversations;
                self.conversations_loaded = true;
                // The chat on screen is being read: a count the list brings
                // for it is already seen.
                if self.history_loaded {
                    let open = self.scope.conversation.clone();
                    self.clear_unread(&open);
                }
            }
            Reply::ArchivedConversations(page) => {
                self.archived = page
                    .conversations
                    .into_iter()
                    .filter(|conversation| conversation.archived_at.is_some())
                    .collect();
                self.archived_loaded = true;
            }
            Reply::RenamedConversation(conversation) => {
                match self
                    .conversations
                    .iter_mut()
                    .find(|existing| existing.id == conversation.id)
                {
                    Some(existing) => *existing = conversation,
                    None => self.conversations.push(conversation),
                }
            }
            Reply::ArchivedConversation(id) => {
                self.conversations
                    .retain(|conversation| conversation.id != id);
            }
            Reply::UnarchivedConversation(id) => {
                self.archived.retain(|conversation| conversation.id != id);
            }
            Reply::Memories(memories) => {
                self.memories = memories;
                self.memories_loaded = true;
            }
            Reply::Tasks(tasks) => {
                self.tasks = tasks;
                self.tasks_loaded = true;
            }
            Reply::AddedTask(task) | Reply::UpdatedTask(task) => {
                if let Some(existing) = self.tasks.iter_mut().find(|t| t.id == task.id) {
                    *existing = task;
                } else {
                    self.tasks.insert(0, task);
                }
                self.tasks_loaded = true;
            }
            Reply::DeletedTask(id) => {
                self.tasks.retain(|task| task.id != id);
            }
            Reply::TaskPrefs(prefs) => {
                self.task_prefs = Some(prefs);
            }
            Reply::TaskSyncStatus(status) => {
                self.task_sync = Some(status);
            }
            Reply::TaskSyncReport(_report) => {
                // The next ListTasks picks up whatever the sync changed.
            }
            Reply::TaskEvents(result) => {
                self.task_events = result.events;
                self.task_calendar_warnings = result.warnings;
            }
            Reply::AddedMemory(memory) => {
                if let Some(existing) = self
                    .memories
                    .iter_mut()
                    .find(|existing| existing.id == memory.id)
                {
                    *existing = memory;
                } else {
                    self.memories.insert(0, memory);
                }
                self.memories_loaded = true;
            }
            Reply::UpdatedMemory(memory) => {
                if let Some(existing) = self
                    .memories
                    .iter_mut()
                    .find(|existing| existing.id == memory.id)
                {
                    *existing = memory;
                }
            }
            Reply::MemoryStats(stats) => {
                self.memory_stats = Some(stats);
            }
            Reply::DeletedMemory(id) => {
                self.memories.retain(|memory| memory.id != id);
            }
            Reply::Providers(providers) => {
                self.providers = providers;
                self.providers_loaded = true;
            }
            Reply::Connectors(connectors) => {
                self.connectors = connectors;
                self.connectors_loaded = true;
            }
            Reply::Team(team) => {
                self.team = Some(team);
                self.team_loaded = true;
                self.team_loading = false;
                self.team_error = None;
            }
            Reply::Library(entries) => {
                self.library = entries;
                self.library_loaded = true;
                self.library_loading = false;
                self.library_error = None;
            }
            Reply::MediaJobs(jobs) => self.media_jobs = jobs,
            Reply::Logs(entries) => {
                self.logs_error = None;
                match entries {
                    Some(entries) => {
                        self.logs = entries;
                        self.logs_supported = true;
                    }
                    // The server predates the logs route: the tab shows a
                    // notice instead of an empty list.
                    None => {
                        self.logs.clear();
                        self.logs_supported = false;
                    }
                }
                self.logs_loaded = true;
            }
            Reply::Workflows(snapshot) => {
                self.workflows = snapshot;
                self.workflows_loaded = true;
                self.workflows_error = None;
            }
            Reply::DocPreview { hash, preview } => {
                self.doc_previews.insert(hash, preview);
            }
            Reply::Preview { hash, data_url } => {
                self.media_previews.insert(hash, data_url);
            }
            Reply::TurnLimits(view) => {
                self.turn_limits = Some(view);
                self.turn_limits_error = None;
            }
            Reply::MemorySettings(view) => {
                self.memory_settings = Some(view);
                self.memory_settings_error = None;
            }
            Reply::Mem0KeySaved | Reply::Mem0KeyDeleted => {
                if let Some(settings) = self.memory_settings.as_mut() {
                    settings.mem0.configured = matches!(reply, Reply::Mem0KeySaved);
                }
                self.memory_settings_error = None;
            }
            Reply::BotLibrary(library) => {
                self.bot_library_loading = false;
                self.bot_library = Some(library);
            }
            Reply::TurnTraces { conversation, body } => {
                self.turns.load(&conversation, &body);
            }
            Reply::ChatPlan { plan, auto_approve } => {
                self.plan = plan;
                self.auto_approve = auto_approve;
            }
            Reply::Pins { conversation, pins } => {
                // Only the open conversation's pins are kept.
                if conversation == self.scope.conversation {
                    self.pins = pins;
                }
            }
            // The session re-reads the pins after a write, and opens a branch.
            Reply::PinWritten | Reply::Branched { .. } => {}
            Reply::AutoApprove(enabled) => self.auto_approve = enabled,
            Reply::Thinking(level) => {
                if let Some(catalog) = self.catalog.as_mut() {
                    catalog.thinking.level = level;
                }
            }
            Reply::Transcribed(transcription) => {
                self.transcript = Some(transcription.text);
                self.transcript_error = None;
            }
            // Bytes are intercepted by the session before they reach state;
            // this arm only keeps the match exhaustive.
            Reply::Artifact { .. } => {}
            // The session keeps uploaded attachments on the composer draft.
            Reply::Attached(_) => {}
            // The stop result is shown as a toast by the session.
            Reply::Stopping(_) => {}
            Reply::OAuthSignedIn { id, device_code } => {
                self.oauth_result = Some((id, device_code));
            }
            Reply::ConnectorTested(result) => {
                self.connector_tests.insert(result.id.clone(), result);
            }
            // The session applies the optimistic cache update and toast for
            // a saved bot config; the state only keeps the match exhaustive.
            Reply::BotConfigSaved { .. } | Reply::ProviderSaved { .. } => {}
            // Applied by the session (it owns the editable draft).
            Reply::Voice(settings) => {
                self.voice = Some(settings);
            }
            Reply::AdminSaved
            | Reply::BotSettingsSaved
            | Reply::AdminRestarted
            | Reply::ProviderKeySaved
            | Reply::DefaultRouteSaved => {}
            Reply::ProviderTested { id, result } => {
                self.provider_tests.insert(id, result);
            }
            Reply::AccountDone(done) => {
                if let crate::worker::AccountDone::Tested {
                    provider,
                    account,
                    result,
                } = done
                {
                    self.account_tests
                        .insert(format!("{provider}/{account}"), result);
                }
            }
            // The session applies the saved route and gateway state.
            Reply::RouteSaved
            | Reply::GatewayStatus { .. }
            | Reply::GatewayToken { .. }
            | Reply::GatewayCliImported { .. }
            | Reply::GatewaySigninCompleted { .. } => {}
            Reply::Runs(handoffs) => self.runs.set_ledger(handoffs),
            // The session asks for the list again after an action.
            Reply::RunActed => self.runs.stale = true,
            Reply::RouteEvents(events) => {
                self.route_events = events.events;
                self.route_chain = events.chain;
                self.route_events_loaded = true;
            }
            Reply::AvatarImage {
                target,
                version,
                data_url,
            } => {
                self.avatars
                    .insert(target.key(), AvatarImage { version, data_url });
            }
            // The session reacts to these (it owns the drafts they came from).
            Reply::AvatarSaved(_) | Reply::ToolsSaved | Reply::CardWritten => {}
            Reply::CreatedGroup(group) => self.created_group = Some(group),
            Reply::Onboarding(onboarding) => self.onboarding = Some(onboarding),
        }
        true
    }

    pub fn fail(&mut self, scope: &Scope, kind: OperationKind, error: ApiError) -> bool {
        if !self.scope.accepts(scope) {
            return false;
        }
        // Both belong to the sheet that asked: its error stays in the sheet.
        if matches!(kind, OperationKind::BotCatalog | OperationKind::BotInstall) {
            self.shipped_installing = None;
            self.shipped_error = Some(error.to_string());
            return true;
        }
        let mutation = matches!(
            kind,
            OperationKind::Submit
                | OperationKind::Apply
                | OperationKind::Decide
                | OperationKind::RevokeStandingGrant
                | OperationKind::CreateBot
                | OperationKind::CreateConversation
                | OperationKind::CreateSkill
                | OperationKind::CreateBotChat
                | OperationKind::SetBotRefresh
                | OperationKind::RenameConversation
                | OperationKind::ArchiveConversation
                | OperationKind::UnarchiveConversation
                | OperationKind::AddMemory
                | OperationKind::UpdateMemory
                | OperationKind::SetMemoryStatus
                | OperationKind::DeleteMemory
                | OperationKind::WorkflowsWrite
                | OperationKind::MarketplaceWrite
                | OperationKind::AddTask
                | OperationKind::SetTaskStatus
                | OperationKind::DeleteTask
                | OperationKind::TeamWrite
                | OperationKind::BotSettingsWrite
                | OperationKind::BotLifecycle
                | OperationKind::BotConfigWrite
                | OperationKind::CreateGroup
                | OperationKind::OnboardingWrite
                | OperationKind::ToolsWrite
                | OperationKind::CardWrite
                | OperationKind::RunAction
        );
        if mutation && error.unknown_outcome() {
            self.unknown_outcome = true;
            let operation = match kind {
                OperationKind::Submit => "submission",
                OperationKind::Decide => "approval decision",
                OperationKind::RevokeStandingGrant => "standing grant revoke",
                OperationKind::CreateBot => "bot scaffold",
                OperationKind::CreateConversation => "conversation create",
                OperationKind::CreateSkill => "skill create",
                OperationKind::CreateBotChat => "new chat",
                OperationKind::SetBotRefresh => "memory refresh change",
                OperationKind::RenameConversation => "rename",
                OperationKind::ArchiveConversation => "archive",
                OperationKind::UnarchiveConversation => "unarchive",
                OperationKind::AddMemory => "memory write",
                OperationKind::UpdateMemory
                | OperationKind::SetMemoryStatus
                | OperationKind::DeleteMemory => "memory change",
                OperationKind::WorkflowsWrite => "workflow change",
                OperationKind::MarketplaceWrite => "plugin change",
                OperationKind::AddTask
                | OperationKind::SetTaskStatus
                | OperationKind::DeleteTask => "task change",
                OperationKind::TeamWrite => "team update",
                OperationKind::BotSettingsWrite | OperationKind::BotLifecycle => "bot change",
                OperationKind::BotConfigWrite => "bot config update",
                OperationKind::CreateGroup => "group create",
                OperationKind::OnboardingWrite => "interview step",
                OperationKind::ToolsWrite => "capability change",
                OperationKind::CardWrite => "card reply",
                OperationKind::RunAction => "subagent change",
                _ => "model change",
            };
            self.error = Some(format!(
                "Unknown {operation} outcome. It may have reached the server. Do not resend. Use Refresh / retry reads to inspect history and the saved selection. {error}"
            ));
        } else if kind == OperationKind::Apply && error == ApiError::Http(422) {
            self.error = Some(
                "The server rejected that model selection. Refresh, reopen Model routing, and pick a listed provider and model. If the list is empty, ask the admin to allow more models."
                    .into(),
            );
        } else {
            self.error = Some(error.to_string());
        }
        true
    }
}

/// The label a shipped bot wears before the owner has it: its title, or the
/// humanized id when the template has none.
pub fn shipped_label(bot: &ShippedBot) -> String {
    bot.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| crate::session::humanize_label(&bot.id))
}

/// "Meet your team" order: the bots the owner does not have yet first, then
/// by label, so the ones to add are at the top.
pub fn meet_order(bots: &[ShippedBot]) -> Vec<&ShippedBot> {
    let mut ordered: Vec<&ShippedBot> = bots.iter().collect();
    ordered.sort_by_cached_key(|bot| {
        (
            bot.installed,
            shipped_label(bot).to_lowercase(),
            bot.id.clone(),
        )
    });
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BotSummary, Catalog, ConnectorStatus, ConversationPage, ConversationSummary, CreatedBot,
        CreatedConversation, CreatedSkill, Health, History, MemoryEntry, Message, ProviderStatus,
        Role, SecretStatus, Selection, SkillSummary, Task, TaskStatus, Team, TeamMember, TeamMode,
    };

    fn catalog() -> Catalog {
        serde_json::from_str(r#"{"providers":[{"id":"approved","models":["small","large"],"data_egress_approved":true}],"selection":{"provider":"approved","model":"small"}}"#).unwrap()
    }

    #[test]
    fn thinking_reply_updates_the_catalog_level() {
        let mut state = State::default();
        state.new_scope("first".into(), false);
        let scope = state.scope.clone();
        state.receive(&scope, Reply::Catalog(catalog()));
        state.receive(&scope, Reply::Thinking(Some("high".into())));
        assert_eq!(
            state.catalog.as_ref().unwrap().thinking.level.as_deref(),
            Some("high")
        );
        state.receive(&scope, Reply::Thinking(None));
        assert!(state.catalog.as_ref().unwrap().thinking.level.is_none());
    }

    #[test]
    fn disconnect_and_conversation_change_ignore_late_success_and_errors() {
        let mut state = State::default();
        state.new_scope("first".into(), false);
        let first = state.scope.clone();
        state.receive(
            &first,
            Reply::Health(Health {
                ok: true,
                version: "test".into(),
                ..Health::default()
            }),
        );
        state.receive(&first, Reply::Catalog(catalog()));
        assert!(state.connected);
        state.new_scope("second".into(), true);
        assert!(!state.receive(&first, Reply::Catalog(catalog())));
        assert!(state.catalog.is_none());
        assert!(!state.fail(&first, OperationKind::Submit, ApiError::Transport));
        assert!(state.error.is_none());
        let second = state.scope.clone();
        state.disconnect();
        assert!(!state.receive(
            &second,
            Reply::Health(Health {
                ok: true,
                version: "late".into(),
                ..Health::default()
            })
        ));
        assert!(!state.connected);
        assert!(state.messages.is_empty());
    }

    #[test]
    fn selecting_a_draft_never_silently_changes_the_active_selection() {
        let mut state = State::default();
        let scope = state.scope.clone();
        state.receive(&scope, Reply::Catalog(catalog()));
        state.draft.model = "large".into();
        assert_eq!(state.catalog.as_ref().unwrap().selection.model, "small");
        assert!(!state.can_send(), "cannot send with unapplied changes");
        state.receive(
            &scope,
            Reply::Selection(Selection {
                provider: "approved".into(),
                model: "large".into(),
                account: None,
            }),
        );
        assert_eq!(state.catalog.as_ref().unwrap().selection.model, "large");
    }

    #[test]
    fn unknown_submit_blocks_sending_and_never_schedules_resubmission() {
        let mut state = State {
            connected: true,
            ..State::default()
        };
        let scope = state.scope.clone();
        state.receive(&scope, Reply::Catalog(catalog()));
        state.history_loaded = true;
        assert!(state.can_send());
        state.fail(&scope, OperationKind::Submit, ApiError::Transport);
        assert!(state.unknown_outcome);
        assert!(!state.can_send());
        assert!(
            state
                .error
                .as_ref()
                .unwrap()
                .contains("Unknown submission outcome")
        );
    }

    #[test]
    fn merge_transcript_keeps_stable_rows_and_pairs_optimistic_user() {
        let opt = Message {
            id: "opt-99".into(),
            role: Role::User,
            content: "hello".into(),
            created_at: "Just now".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let bot = Message {
            id: "m-bot".into(),
            role: Role::Assistant,
            content: "hi there".into(),
            created_at: "2026-11-09T12:00:00Z".into(),
            name: None,
            bot: Some("main".into()),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let current = vec![opt.clone(), bot.clone()];
        let incoming = vec![
            Message {
                id: "m-user".into(),
                role: Role::User,
                content: "hello".into(),
                created_at: "2026-11-09T12:00:01Z".into(),
                name: None,
                bot: None,
                attachments: Vec::new(),
                limit_reached: false,
                turn_id: None,
            },
            Message {
                id: "m-bot".into(),
                role: Role::Assistant,
                content: "hi there, friend".into(),
                created_at: "2026-11-09T12:00:02Z".into(),
                name: None,
                bot: Some("main".into()),
                attachments: Vec::new(),
                limit_reached: false,
                turn_id: None,
            },
        ];
        let merged = merge_transcript(&current, incoming);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id, "m-user");
        assert_eq!(merged[0].content, "hello");
        assert_eq!(merged[1].id, "m-bot");
        assert_eq!(merged[1].content, "hi there, friend");
        let again = merge_transcript(&merged, merged.clone());
        assert_eq!(again[1].content, merged[1].content);
        assert_eq!(again[1].id, merged[1].id);
    }

    #[test]
    fn merge_transcript_keeps_longer_assistant_on_stale_history() {
        let live = Message {
            id: "m-bot".into(),
            role: Role::Assistant,
            content: "Hello, this is still growing on screen".into(),
            created_at: "2026-11-09T12:00:02Z".into(),
            name: None,
            bot: Some("main".into()),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let current = vec![live.clone()];
        let mut stale = live.clone();
        stale.content = "Hello".into();
        let merged = merge_transcript(&current, vec![stale]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].content, live.content);
        let mut done = live.clone();
        done.content = "Hello, this is still growing on screen, done".into();
        let fresher = merge_transcript(&merged, vec![done]);
        assert_eq!(
            fresher[0].content,
            "Hello, this is still growing on screen, done"
        );
    }

    #[test]
    fn merge_transcript_counts_unicode_for_assistant_regression() {
        let live = Message {
            id: "m-bot".into(),
            role: Role::Assistant,
            content: "café ☕ and more".into(),
            created_at: "2026-11-09T12:00:02Z".into(),
            name: None,
            bot: Some("main".into()),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let current = vec![live.clone()];
        let mut stale = live.clone();
        stale.content = "café".into();
        let merged = merge_transcript(&current, vec![stale]);
        assert_eq!(merged[0].content, live.content);
    }

    #[test]
    fn merge_transcript_shorter_user_row_takes_incoming() {
        let live = Message {
            id: "m-user".into(),
            role: Role::User,
            content: "draft with typos fixed later".into(),
            created_at: "Just now".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let mut shorter = live.clone();
        shorter.content = "draft".into();
        let merged = merge_transcript(std::slice::from_ref(&live), vec![shorter.clone()]);
        assert_eq!(merged[0].content, shorter.content);
    }

    #[test]
    fn merge_transcript_keeps_limit_reached_when_preserving_longer_assistant() {
        let live = Message {
            id: "m-bot".into(),
            role: Role::Assistant,
            content: "long streaming answer".into(),
            created_at: "2026-11-09T12:00:02Z".into(),
            name: None,
            bot: Some("main".into()),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let current = vec![live.clone()];
        let mut stale = live.clone();
        stale.content = "long".into();
        stale.limit_reached = true;
        let merged = merge_transcript(&current, vec![stale]);
        assert_eq!(merged[0].content, live.content);
        assert!(merged[0].limit_reached);
    }

    #[test]
    fn merge_transcript_keeps_in_flight_opt_not_yet_on_server() {
        let opt = Message {
            id: "opt-1".into(),
            role: Role::User,
            content: "wait".into(),
            created_at: "Just now".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let merged = merge_transcript(std::slice::from_ref(&opt), Vec::new());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, "opt-1");
    }

    #[test]
    fn merge_transcript_pairs_optimistic_even_before_server_attaches_chips_or_with_whitespace() {
        let chip = crate::AttachmentInfo {
            id: "att-1".into(),
            filename: "deck.pptx".into(),
            mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation"
                .into(),
            size_bytes: 5700,
            is_image: false,
        };
        let opt = Message {
            id: "opt-1".into(),
            role: Role::User,
            content: "  hi, please read this =)  ".into(),
            created_at: "Just now".into(),
            name: None,
            bot: None,
            attachments: vec![chip.clone()],
            limit_reached: false,
            turn_id: None,
        };
        // Server row arrives before attachment link finalized (attachments: []) and trimmed.
        let server_user = Message {
            id: "srv-u1".into(),
            role: Role::User,
            content: "hi, please read this =)".into(),
            created_at: "2026-11-29T19:10:00Z".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: Some("turn-1".into()),
        };
        let merged = merge_transcript(&[opt], vec![server_user]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, "srv-u1");
        assert_eq!(merged[0].attachments.len(), 1);
        assert_eq!(merged[0].attachments[0].id, "att-1");
    }

    #[test]
    fn merge_transcript_pairs_empty_text_attachment_placeholder_and_drops_stale_opt() {
        let chip = crate::AttachmentInfo {
            id: "att-2".into(),
            filename: "scan.pdf".into(),
            mime: "application/pdf".into(),
            size_bytes: 1200,
            is_image: false,
        };
        let opt_empty = Message {
            id: "opt-1".into(),
            role: Role::User,
            content: String::new(),
            created_at: "Just now".into(),
            name: None,
            bot: None,
            attachments: vec![chip],
            limit_reached: false,
            turn_id: None,
        };
        let srv_placeholder = Message {
            id: "srv-u2".into(),
            role: Role::User,
            content: "Please review the attached file(s).".into(),
            created_at: "2026-11-29T19:11:00Z".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: Some("turn-2".into()),
        };
        let merged = merge_transcript(&[opt_empty], vec![srv_placeholder.clone()]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, "srv-u2");

        // Even if an opt-* bubble somehow remained orphaned while a server user
        // message already matched it AND a new assistant reply arrived after it,
        // the stale opt-* row is dropped instead of sticking at the bottom.
        let orphan_opt = Message {
            id: "opt-99".into(),
            role: Role::User,
            content: "hello".into(),
            created_at: "Just now".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        };
        let srv_user = Message {
            id: "srv-u3".into(),
            role: Role::User,
            content: "hello".into(),
            created_at: "2026-11-29T19:12:00Z".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: Some("turn-3".into()),
        };
        let srv_assistant = Message {
            id: "srv-a3".into(),
            role: Role::Assistant,
            content: "Done.".into(),
            created_at: "2026-11-29T19:12:05Z".into(),
            name: Some("maker".into()),
            bot: Some("maker".into()),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: Some("turn-3".into()),
        };
        let merged = merge_transcript(
            &[srv_user.clone(), orphan_opt],
            vec![srv_user, srv_assistant],
        );
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().all(|m| !m.id.starts_with("opt-")));
    }

    #[test]
    fn disconnect_clears_visible_sensitive_state() {
        let mut state = State::default();
        state.messages.push(Message {
            id: "m".into(),
            role: Role::Assistant,
            content: "sensitive fixture".into(),
            created_at: "now".into(),
            name: Some("analyst".into()),
            bot: Some("analyst".into()),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        });
        state.task = Some(Task {
            id: "t".into(),
            kind: "chat".into(),
            bot: "owner".into(),
            status: TaskStatus::AwaitingApproval,
        });
        state.error = Some("old error".into());
        state.disconnect();
        assert!(state.messages.is_empty());
        assert!(state.task.is_none());
        assert!(state.error.is_none());
    }

    #[test]
    fn unknown_scaffold_is_not_a_clean_rejection_and_disconnect_clears_fleet_results() {
        let mut state = State {
            connected: true,
            ..State::default()
        };
        let scope = state.scope.clone();
        state.fail(&scope, OperationKind::CreateBot, ApiError::Transport);
        assert!(state.unknown_outcome);
        assert!(
            state
                .error
                .as_deref()
                .unwrap()
                .contains("Unknown bot scaffold outcome")
        );
        assert!(state.error.as_deref().unwrap().contains("Do not resend"));
        let mut clean = State {
            connected: true,
            ..State::default()
        };
        let clean_scope = clean.scope.clone();
        clean.fail(&clean_scope, OperationKind::CreateBot, ApiError::Http(409));
        assert!(!clean.unknown_outcome);
        clean.fail(
            &clean_scope,
            OperationKind::CreateConversation,
            ApiError::Http(422),
        );
        assert!(!clean.unknown_outcome);
        clean.fail(
            &clean_scope,
            OperationKind::CreateSkill,
            ApiError::Http(409),
        );
        assert!(!clean.unknown_outcome);
        clean.fail(&clean_scope, OperationKind::ListSkills, ApiError::Transport);
        assert!(!clean.unknown_outcome);

        state.fail(&scope, OperationKind::CreateSkill, ApiError::Transport);
        assert!(
            state
                .error
                .as_deref()
                .unwrap()
                .contains("Unknown skill create outcome")
        );

        state.created_bot = Some(CreatedBot {
            id: "notes".into(),
            enabled: false,
            role: "specialist".into(),
            live: false,
            tools: vec!["skill_list".into()],
            skills: Vec::new(),
            require_approval: Vec::new(),
            bot_file: "bots/notes.toml".into(),
            prompt_file: "prompts/notes.txt".into(),
        });
        state.created_conversation = Some(CreatedConversation {
            id: "sec:finance".into(),
            kind: "section".into(),
            parent_id: None,
            accepts_turns: false,
        });
        state.created_skill = Some(CreatedSkill {
            id: "notes-pack".into(),
            name: "Notes Pack".into(),
            description: "Short summary".into(),
            file: "skills/notes-pack/SKILL.md".into(),
            live: false,
        });
        state.listed_skills.push(SkillSummary {
            id: "ask".into(),
            name: "Ask".into(),
            description: "Synthetic summary".into(),
            pack: None,
        });
        state.skills_loaded = true;
        state.listed_bots.push(BotSummary {
            id: "analyst".into(),
            role: "specialist".into(),
            enabled: true,
            live: true,
            model: None,
            display_name: Some("Analyst".into()),
            title: None,
            description: None,
            avatar: Some("A".into()),
            avatar_version: None,
            tools: vec!["skill_list".into()],
            skills: vec!["ask".into()],
            require_approval: Vec::new(),
            strict_tools: false,
            packs: Vec::new(),
        });
        state.bots_loaded = true;
        state.new_scope("dir:analyst".into(), true);
        assert!(state.created_bot.is_some());
        assert!(state.created_conversation.is_some());
        assert!(state.created_skill.is_some());
        assert!(state.skills_loaded);
        assert!(state.bots_loaded);
        state.disconnect();
        assert!(state.created_bot.is_none());
        assert!(state.created_conversation.is_none());
        assert!(state.created_skill.is_none());
        assert!(state.listed_skills.is_empty());
        assert!(!state.skills_loaded);
        assert!(state.listed_bots.is_empty());
        assert!(!state.bots_loaded);
    }

    fn summary(id: &str, kind: &str, title: &str) -> ConversationSummary {
        ConversationSummary {
            id: id.into(),
            kind: kind.into(),
            parent_id: None,
            title: Some(title.into()),
            created_at: "2026-10-29T10:00:00.000Z".into(),
            updated_at: "2026-10-29T10:05:00.000Z".into(),
            last_message_at: None,
            archived_at: None,
            unread_count: 0,
            accepts_turns: matches!(kind, "direct" | "room"),
            last_message: None,
            avatar_version: None,
            branched_from: None,
            branch_count: 0,
        }
    }

    #[test]
    fn opening_a_thread_clears_only_that_threads_unread_badge() {
        let mut state = State::default();
        let mut opened = summary("dir:analyst", "direct", "Analyst");
        opened.unread_count = 3;
        let mut other = summary("room:review", "room", "Review");
        other.unread_count = 2;
        state.receive(
            &state.scope.clone(),
            Reply::Conversations(ConversationPage {
                conversations: vec![opened, other],
                next_cursor: None,
            }),
        );
        state.new_scope("dir:analyst".into(), true);
        let scope = state.scope.clone();
        state.receive(&scope, Reply::History(History::default()));
        let opened = state
            .conversations
            .iter()
            .find(|conversation| conversation.id == "dir:analyst")
            .unwrap();
        assert_eq!(opened.unread_count, 0);
        let other = state
            .conversations
            .iter()
            .find(|conversation| conversation.id == "room:review")
            .unwrap();
        assert_eq!(other.unread_count, 2);
    }

    #[test]
    fn archived_keeps_only_archived_rows_and_unarchive_drops_the_row() {
        let mut state = State::default();
        let scope = state.scope.clone();
        let mut archived = summary("dir:analyst", "direct", "Analyst");
        archived.archived_at = Some("2026-10-29T11:00:00.000Z".into());
        state.receive(
            &scope,
            Reply::ArchivedConversations(ConversationPage {
                conversations: vec![archived, summary("room:review", "room", "Review")],
                next_cursor: None,
            }),
        );
        assert!(state.archived_loaded);
        assert_eq!(state.archived.len(), 1);
        assert_eq!(state.archived[0].id, "dir:analyst");
        state.receive(&scope, Reply::UnarchivedConversation("dir:analyst".into()));
        assert!(state.archived.is_empty());
        assert!(state.fail(
            &scope,
            OperationKind::UnarchiveConversation,
            ApiError::Transport
        ));
        assert!(state.unknown_outcome);
        assert!(
            state
                .error
                .as_deref()
                .unwrap()
                .contains("Unknown unarchive outcome")
        );
    }

    fn bot_chat(id: &str, primary: bool) -> crate::bot_chats::BotChat {
        crate::bot_chats::BotChat {
            id: id.to_owned(),
            bot: "analyst".into(),
            title: None,
            primary,
            archived: false,
            carried_from: None,
            created_at: "2026-11-01T00:00:00Z".into(),
            updated_at: "2026-11-01T00:00:00Z".into(),
            last_message_at: None,
            turns: 0,
            has_summary: false,
        }
    }

    fn plugin(slug: &str, installed: bool) -> crate::marketplace::PluginSummary {
        crate::marketplace::PluginSummary {
            slug: slug.into(),
            name: slug.to_uppercase(),
            tagline: String::new(),
            category: "research".into(),
            version: "1.0.0".into(),
            installed,
            enabled: false,
            status: String::new(),
        }
    }

    #[test]
    fn a_new_chat_is_tied_to_its_bot_even_before_the_list_loaded() {
        let mut state = State::default();
        let scope = state.scope.clone();
        assert!(state.bot_chats.is_empty());
        state.receive(
            &scope,
            Reply::BotChatCreated {
                bot: "analyst".into(),
                created: crate::bot_chats::CreatedBotChat {
                    chat: bot_chat("dir:chat-0a1b2c3d4e5f", false),
                    carried_from: None,
                },
            },
        );
        let lists: Vec<_> = state.bot_chats.values().collect();
        assert_eq!(
            crate::bot_chats::bot_of_chat(lists, "dir:chat-0a1b2c3d4e5f").as_deref(),
            Some("analyst")
        );
        assert!(state.bot_chats_loaded.contains("analyst"));
    }

    #[test]
    fn marketplace_replies_fill_the_catalog_and_keep_it_across_switches() {
        let mut state = State::default();
        let scope = state.scope.clone();
        assert!(!state.marketplace_loaded);
        state.receive(
            &scope,
            Reply::MarketplacePlugins(vec![plugin("search", false), plugin("mail", false)]),
        );
        assert!(state.marketplace_loaded);
        assert_eq!(state.marketplace.len(), 2);

        // A change returns the refreshed list; an uninstall keeps the old page
        // until the server's detail arrives.
        state.receive(
            &scope,
            Reply::MarketplaceChanged {
                slug: "search".into(),
                plugins: vec![plugin("search", true), plugin("mail", false)],
                detail: None,
            },
        );
        assert!(state.marketplace[0].installed);
        assert!(state.marketplace_detail.is_none());

        // A failed read earlier is cleared by a good one.
        state.marketplace_error = Some("old".into());
        state.receive(
            &scope,
            Reply::MarketplacePlugins(vec![plugin("search", true)]),
        );
        assert!(state.marketplace_error.is_none());

        // The catalog belongs to the owner, not the open chat.
        state.new_scope("dir:legal".into(), true);
        assert_eq!(state.marketplace.len(), 1);
        assert!(state.marketplace_loaded);
    }

    #[test]
    fn bot_chat_replies_fill_the_list_and_survive_conversation_switches() {
        let mut state = State::default();
        let scope = state.scope.clone();
        state.receive(
            &scope,
            Reply::BotChats(crate::bot_chats::BotChatList {
                bot: "analyst".into(),
                refresh_every_turns: 40,
                chats: vec![bot_chat("dir:analyst", true)],
            }),
        );
        assert!(state.bot_chats_loaded.contains("analyst"));
        assert_eq!(state.bot_chats["analyst"].chats.len(), 1);

        // A new chat is added to the list and remembered for the session to open.
        state.receive(
            &scope,
            Reply::BotChatCreated {
                bot: "analyst".into(),
                created: crate::bot_chats::CreatedBotChat {
                    chat: bot_chat("dir:chat-0a1b2c3d4e5f", false),
                    carried_from: Some("dir:analyst".into()),
                },
            },
        );
        assert_eq!(state.bot_chats["analyst"].chats.len(), 2);
        assert_eq!(
            state.created_bot_chat,
            Some((
                "analyst".into(),
                "dir:chat-0a1b2c3d4e5f".into(),
                Some("dir:analyst".into())
            ))
        );

        state.receive(
            &scope,
            Reply::BotRefreshSet(crate::bot_chats::BotChatSettings {
                bot: "analyst".into(),
                refresh_every_turns: 25,
            }),
        );
        assert_eq!(state.bot_chats["analyst"].refresh_every_turns, 25);

        // Switching conversation keeps the lists: they belong to the owner.
        state.new_scope("dir:legal".into(), true);
        assert_eq!(state.bot_chats["analyst"].chats.len(), 2);
        assert!(state.bot_chats_loaded.contains("analyst"));
    }

    #[test]
    fn directory_and_memory_replies_update_and_survive_conversation_switches() {
        let mut state = State::default();
        let scope = state.scope.clone();
        state.receive(
            &scope,
            Reply::Conversations(ConversationPage {
                conversations: vec![
                    summary("room:review", "room", "Review room"),
                    summary("sec:finance", "section", "Finance"),
                ],
                next_cursor: Some("2026-10-29T10:05:00.000Z|sec:finance".into()),
            }),
        );
        assert!(state.conversations_loaded);
        let mut renamed = summary("room:review", "room", "Operations review");
        renamed.title = Some("Operations review".into());
        state.receive(&scope, Reply::RenamedConversation(renamed));
        assert_eq!(
            state.conversations[0].title.as_deref(),
            Some("Operations review")
        );
        state.receive(&scope, Reply::ArchivedConversation("sec:finance".into()));
        assert_eq!(state.conversations.len(), 1);

        let memory = MemoryEntry {
            id: "mem_1".into(),
            kind: "fact".into(),
            content: "Synthetic fact.".into(),
            source: "operator:desktop".into(),
            created_at: "2026-10-29T10:00:00.000Z".into(),
            updated_at: "2026-10-29T10:00:00.000Z".into(),
            origin: "explicit".into(),
            status: "active".into(),
            bot: None,
            importance: 0.5,
            last_recalled_at: None,
            recall_count: 0,
            scope: "general".into(),
            expires_at: None,
        };
        state.receive(&scope, Reply::AddedMemory(memory.clone()));
        state.receive(&scope, Reply::AddedMemory(memory.clone()));
        assert_eq!(state.memories.len(), 1);
        assert!(state.memories_loaded);
        state.receive(&scope, Reply::DeletedMemory(memory.id));
        assert!(state.memories.is_empty());

        state.receive(
            &scope,
            Reply::Providers(vec![ProviderStatus {
                id: "approved".into(),
                kind: "openai".into(),
                models: vec!["small".into()],
                routing_classes: Vec::new(),
                data_egress_approved: true,
                catalog_fetch: false,
                auth: "api_key".into(),
                catalog_verified: false,
                managed: false,
                status: "ok".into(),
                model_source: "live".into(),
                model_count: 1,
                credential: crate::api::CredentialState {
                    configured: true,
                    own: true,
                    granted: false,
                },
                is_default: false,
                default_model: None,
                accounts: Vec::new(),
                signin: Vec::new(),
                signin_risk: None,
                plan_signin: None,
                signin_setup: None,
                pending_restart: false,
                secrets: std::collections::BTreeMap::from([(
                    "api_key".into(),
                    SecretStatus {
                        name: Some("OPENAI_API_KEY".into()),
                        configured: true,
                    },
                )]),
            }]),
        );
        state.receive(
            &scope,
            Reply::Connectors(vec![ConnectorStatus {
                id: "notion".into(),
                kind: "oauth".into(),
                enabled: false,
                redirect_uri: None,
                api_base: None,
                default_inbox_id: None,
                secrets: std::collections::BTreeMap::new(),
                oauth: None,
                connected: None,
                personal: None,
                key_kind: None,
            }]),
        );
        assert!(state.providers_loaded);
        assert!(state.connectors_loaded);

        state.new_scope("dir:analyst".into(), true);
        assert_eq!(state.conversations.len(), 1, "directory survives a switch");
        assert!(state.providers_loaded);
        state.disconnect();
        assert!(state.conversations.is_empty());
        assert!(state.memories.is_empty());
        assert!(state.providers.is_empty());
        assert!(!state.providers_loaded);
        assert!(state.connectors.is_empty());
    }

    #[test]
    fn plan_and_auto_approve_never_cross_conversations() {
        let mut state = State::default();
        let scope = state.scope.clone();
        assert!(!state.auto_approve, "auto-approve starts off");
        let plan = crate::chat_plan::ChatPlan::from_value(&serde_json::json!({
            "goal": "Prepare the summary",
            "items": [{"text": "Collect figures", "status": "done"}]
        }));
        state.receive(
            &scope,
            Reply::ChatPlan {
                plan,
                auto_approve: true,
            },
        );
        assert!(state.auto_approve);
        assert_eq!(state.plan.as_ref().unwrap().progress(), "1 of 1 done");

        // A late reply for another conversation never lands.
        let other = Scope {
            epoch: scope.epoch + 9,
            conversation: "room:other".into(),
        };
        assert!(!state.receive(&other, Reply::AutoApprove(false)));
        assert!(state.auto_approve);

        // Switching conversation clears both: the switch is re-read from the
        // server for the new chat and never carried over.
        state.new_scope("room:other".into(), true);
        assert!(state.plan.is_none());
        assert!(!state.auto_approve);
        state.disconnect();
        assert!(state.plan.is_none() && !state.auto_approve);
    }

    #[test]
    fn the_team_is_loaded_and_cleared_with_the_conversation() {
        let mut state = State::default();
        let scope = state.scope.clone();
        let team = Team {
            conversation_id: "room:review".into(),
            mode: TeamMode::Selected,
            members: vec![TeamMember {
                bot: "analyst".into(),
                role: "specialist".into(),
                enabled: true,
                live: true,
            }],
            rules: String::new(),
        };
        state.receive(&scope, Reply::Team(team.clone()));
        assert!(state.team_loaded);
        assert_eq!(state.team.as_ref(), Some(&team));
        assert!(state.team_error.is_none());

        // A late team from another conversation never lands.
        let other = Scope {
            epoch: scope.epoch + 9,
            conversation: "room:other".into(),
        };
        assert!(!state.receive(&other, Reply::Team(team.clone())));

        state.new_scope("room:other".into(), true);
        assert!(
            state.team.is_none(),
            "the team does not cross conversations"
        );
        assert!(!state.team_loaded);
        assert!(state.team_error.is_none());
        state.disconnect();
        assert!(state.team.is_none());
    }

    #[test]
    fn an_unknown_team_write_blocks_further_sends() {
        let mut state = State {
            connected: true,
            ..State::default()
        };
        let scope = state.scope.clone();
        state.receive(&scope, Reply::Catalog(catalog()));
        state.history_loaded = true;
        assert!(state.can_send());
        state.fail(&scope, OperationKind::TeamWrite, ApiError::Transport);
        assert!(state.unknown_outcome);
        assert!(!state.can_send());
        assert!(
            state
                .error
                .as_ref()
                .unwrap()
                .contains("Unknown team update outcome")
        );
    }

    fn shipped(id: &str, title: Option<&str>, installed: bool) -> ShippedBot {
        ShippedBot {
            id: id.into(),
            title: title.map(str::to_owned),
            description: None,
            role: "specialist".into(),
            installed,
            enabled: installed,
            avatar_version: None,
            catalog_only: false,
        }
    }

    #[test]
    fn meet_order_puts_bots_to_add_first_then_by_title() {
        let bots = vec![
            shipped("zeta", Some("Analyst"), false),
            shipped("alpha", Some("Writer"), true),
            shipped("beta", Some("builder"), false),
            shipped("gamma", None, false),
        ];
        let order: Vec<&str> = meet_order(&bots)
            .iter()
            .map(|bot| bot.id.as_str())
            .collect();
        // Not installed first; labels compare case-insensitively ("analyst",
        // "builder", "gamma"); the id is the tie-break, so the order never
        // depends on the server's list order.
        assert_eq!(order, ["zeta", "beta", "gamma", "alpha"]);
    }

    #[test]
    fn a_catalog_entry_without_enabled_reads_as_off() {
        let bot: ShippedBot =
            serde_json::from_str(r#"{"id":"a","role":"specialist","installed":true}"#).unwrap();
        assert!(bot.installed && !bot.enabled);
    }

    #[test]
    fn shipped_label_prefers_the_title_and_falls_back_to_the_id() {
        assert_eq!(
            shipped_label(&shipped("marketing-lead", Some("  Marketing lead "), false)),
            "Marketing lead"
        );
        assert_eq!(
            shipped_label(&shipped("marketing-lead", Some("  "), false)),
            "Marketing Lead"
        );
    }

    #[test]
    fn installing_a_shipped_bot_flips_its_flag_and_failures_stay_in_the_sheet() {
        let mut state = State::default();
        let scope = state.scope.clone();
        state.receive(
            &scope,
            Reply::ShippedBots(vec![shipped("analyst", Some("Analyst"), false)]),
        );
        assert!(state.shipped_loaded);
        state.shipped_installing = Some("analyst".into());
        state.receive(&scope, Reply::ShippedBotInstalled("analyst".into()));
        assert!(state.shipped_bots[0].installed);
        assert!(state.shipped_installing.is_none());

        state.shipped_installing = Some("writer".into());
        state.fail(&scope, OperationKind::BotInstall, ApiError::Http(409));
        assert!(state.shipped_installing.is_none());
        assert!(state.shipped_error.as_ref().unwrap().contains("409"));
        assert!(state.error.is_none(), "the global banner stays clear");
        assert!(!state.unknown_outcome);
    }

    #[test]
    fn transport_failure_on_standing_grant_task_or_memory_mutation_sets_unknown_outcome() {
        for kind in [
            OperationKind::RevokeStandingGrant,
            OperationKind::UpdateMemory,
            OperationKind::SetMemoryStatus,
            OperationKind::DeleteMemory,
            OperationKind::WorkflowsWrite,
            OperationKind::MarketplaceWrite,
            OperationKind::AddTask,
            OperationKind::SetTaskStatus,
            OperationKind::DeleteTask,
            OperationKind::BotSettingsWrite,
            OperationKind::BotLifecycle,
        ] {
            let mut state = State {
                connected: true,
                ..State::default()
            };
            let scope = state.scope.clone();
            state.fail(&scope, kind, ApiError::Transport);
            assert!(state.unknown_outcome, "{kind:?} must flag unknown_outcome");
            assert!(
                state
                    .error
                    .as_deref()
                    .is_some_and(|text| text.contains("Unknown ")),
                "{kind:?}: {:?}",
                state.error
            );
        }
    }

    fn row(id: &str, role: Role, text: &str) -> Message {
        Message {
            id: id.into(),
            role,
            content: text.into(),
            created_at: "2026-10-29T10:00:00.000Z".into(),
            name: None,
            bot: None,
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        }
    }

    fn page(ids: &[&str], has_more: bool) -> History {
        History {
            messages: ids
                .iter()
                .map(|id| row(id, Role::Assistant, "synthetic"))
                .collect(),
            has_more,
            ..History::default()
        }
    }

    #[test]
    fn a_stalled_transcript_turns_into_a_retryable_failure() {
        let mut state = State {
            connected: true,
            ..State::default()
        };
        let start = Instant::now();
        assert!(!state.note_history_wait(start));
        assert!(!state.note_history_wait(start + Duration::from_secs(3)));
        assert!(!state.history_failed);
        assert!(state.note_history_wait(start + HISTORY_STALL));
        assert!(state.history_failed);
        // Retry goes back to the skeleton and restarts the clock.
        state.begin_history_retry(start + Duration::from_secs(9));
        assert!(!state.history_failed);
        assert!(!state.note_history_wait(start + Duration::from_secs(12)));
        assert!(state.note_history_wait(start + Duration::from_secs(9) + HISTORY_STALL));
        // A transcript ends the wait and the failure.
        let scope = state.scope.clone();
        state.receive(&scope, Reply::History(page(&["m1"], false)));
        assert!(state.history_loaded);
        assert!(!state.history_failed);
        assert!(state.history_started.is_none());
        assert!(!state.note_history_wait(start + Duration::from_secs(60)));
    }

    #[test]
    fn a_disconnected_session_never_times_a_transcript_out() {
        let mut state = State::default();
        let start = Instant::now();
        assert!(!state.note_history_wait(start));
        assert!(!state.note_history_wait(start + Duration::from_secs(60)));
        assert!(!state.history_failed);
    }

    #[test]
    fn unrelated_failures_do_not_clear_a_history_failure() {
        let mut state = State {
            connected: true,
            history_failed: true,
            ..State::default()
        };
        let scope = state.scope.clone();
        state.fail(&scope, OperationKind::History, ApiError::Transport);
        // Another arm resetting the global banner leaves the flag alone.
        state.error = None;
        assert!(state.history_failed);
    }

    #[test]
    fn older_pages_go_in_front_and_survive_a_newest_page_refresh() {
        let mut state = State {
            connected: true,
            ..State::default()
        };
        let scope = state.scope.clone();
        state.receive(&scope, Reply::History(page(&["m3", "m4"], true)));
        assert!(state.has_more_history);
        state.older_loading = true;
        state.receive(
            &scope,
            Reply::HistoryOlder(page(&["m1", "m2", "m3"], false)),
        );
        let ids: Vec<&str> = state.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["m1", "m2", "m3", "m4"]);
        assert!(!state.has_more_history);
        assert!(!state.older_loading);
        // A poll brings the newest page again, with one new row.
        state.receive(&scope, Reply::History(page(&["m3", "m4", "m5"], true)));
        let ids: Vec<&str> = state.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["m1", "m2", "m3", "m4", "m5"]);
        assert!(
            !state.has_more_history,
            "the cursor stays with the oldest row"
        );
    }

    #[test]
    fn a_degraded_cards_read_keeps_the_cards_on_screen() {
        let mut state = State {
            connected: true,
            ..State::default()
        };
        let scope = state.scope.clone();
        state.receive(&scope, Reply::History(page(&["m1"], false)));
        state.cards_degraded = false;
        let mut degraded = page(&["m1", "m2"], false);
        degraded.cards_degraded = true;
        state.receive(&scope, Reply::History(degraded));
        assert!(state.cards_degraded);
        assert_eq!(state.messages.len(), 2);
        state.receive(&scope, Reply::History(page(&["m1", "m2"], false)));
        assert!(!state.cards_degraded);
    }

    #[test]
    fn opening_a_chat_clears_its_badge_only() {
        let mut state = State::default();
        let mut open = ConversationSummary {
            id: "dir:analyst".into(),
            kind: "direct".into(),
            parent_id: None,
            title: None,
            created_at: String::new(),
            updated_at: String::new(),
            last_message_at: None,
            archived_at: None,
            unread_count: 4,
            accepts_turns: true,
            last_message: None,
            avatar_version: None,
            branched_from: None,
            branch_count: 0,
        };
        let mut other = open.clone();
        other.id = "room:review".into();
        other.unread_count = 6;
        open.unread_count = 4;
        state.conversations = vec![open, other];
        state.clear_unread("dir:analyst");
        assert_eq!(state.conversations[0].unread_count, 0);
        assert_eq!(state.conversations[1].unread_count, 6);
    }

    #[test]
    fn terminal_task_clears_stopping_and_logs_reply_clears_logs_error() {
        let mut state = State::default();
        let scope = state.scope.clone();
        state.stopping = true;
        state.logs_error = Some("Admin access is required to view server logs.".into());

        state.receive(
            &scope,
            Reply::Task(Task {
                id: "t1".into(),
                kind: "turn".into(),
                bot: "main".into(),
                status: TaskStatus::Running,
            }),
        );
        assert!(state.stopping);

        state.receive(
            &scope,
            Reply::Task(Task {
                id: "t1".into(),
                kind: "turn".into(),
                bot: "main".into(),
                status: TaskStatus::Cancelled,
            }),
        );
        assert!(!state.stopping);

        state.receive(&scope, Reply::Logs(Some(Vec::new())));
        assert!(state.logs_error.is_none());
        assert!(state.logs_loaded);
        assert!(state.logs_supported);
    }
}
