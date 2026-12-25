use reqwest::{Method, blocking::Client, redirect::Policy};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    io::Read,
    net::SocketAddr,
    time::Duration,
};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

mod browser;
mod composio;
mod extra;
mod panel;
mod profiles;
pub use browser::*;
pub use composio::*;
pub use extra::*;
pub use panel::*;
pub use profiles::*;

const MAX_RESPONSE: u64 = 2 * 1024 * 1024;

/// Largest error body read for a rejection message.
const MAX_ERROR_BODY: u64 = 4 * 1024;

/// The `error` sentence of a rejection body, if it is safe to show: short,
/// one line, and not empty. `None` keeps the generic status text.
pub fn rejection_message(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let message = value.get("error")?.as_str()?.trim();
    (!message.is_empty() && message.len() <= 200 && !message.chars().any(char::is_control))
        .then(|| message.to_owned())
}

/// The `(code, error)` pair of a coded error body, if both are safe to show:
/// bounded, single-line, no control characters. `None` keeps the generic
/// status text.
pub fn coded_message(body: &[u8]) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let code = value.get("code")?.as_str()?.trim();
    let message = value.get("error")?.as_str()?.trim();
    let safe_code = !code.is_empty()
        && code.len() <= 64
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    let safe_message =
        !message.is_empty() && message.len() <= 200 && !message.chars().any(char::is_control);
    (safe_code && safe_message).then(|| (code.to_owned(), message.to_owned()))
}
/// Server cap for one artifact download (100 MiB).
const MAX_ARTIFACT_BYTES: u64 = 100 * 1024 * 1024;

/// Server cap for one workspace bundle download (64 MiB, matches the server).
const MAX_WORKSPACE_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;

/// Seconds from the most recent `Retry-After` header on a 429 (0 = none seen).
static LAST_RETRY_AFTER_SECS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Remember the server's `Retry-After` when `response` is a 429.
pub(crate) fn note_rate_limit(response: &reqwest::blocking::Response) {
    if response.status().as_u16() != 429 {
        return;
    }
    let secs = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    LAST_RETRY_AFTER_SECS.store(secs.min(300), std::sync::atomic::Ordering::Relaxed);
}

/// The `Retry-After` seconds from the latest 429, at least 1.
pub fn last_retry_after_secs() -> u64 {
    LAST_RETRY_AFTER_SECS
        .load(std::sync::atomic::Ordering::Relaxed)
        .max(1)
}

/// Exponential backoff for background polls after a 429: the larger of the
/// server's `Retry-After` and `2^attempt` seconds (cap 120 s), plus up to 25%
/// jitter from `jitter_seed`.
pub fn poll_backoff(retry_after_secs: u64, attempt: u32, jitter_seed: u64) -> Duration {
    let exponential = 1u64 << attempt.clamp(1, 7);
    let base = retry_after_secs.max(exponential).min(120);
    let jitter_ms = (jitter_seed % 1000) * base * 250 / 1000;
    Duration::from_millis(base * 1000 + jitter_ms)
}

/// A cheap jitter seed (sub-second clock noise); not security relevant.
pub fn jitter_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::from(d.subsec_nanos()))
        .unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    Validation(&'static str),
    /// A safe, server-authored administration message. Never contains a secret.
    Rejected(String),
    /// A server-authored message with a stable machine `code` (for example
    /// `composio_rejected`). Same safety rule as `Rejected`.
    Coded {
        status: u16,
        code: String,
        message: String,
    },
    Http(u16),
    Transport,
    InvalidResponse,
    TooLarge,
}

impl ApiError {
    /// The longer text for the sign-in and server screens, where the owner
    /// can actually fix the address, certificate or tunnel. Everywhere else a
    /// dropped connection is shown calmly by the reconnect banner.
    pub fn sign_in_text(&self) -> String {
        match self {
            Self::Transport => {
                "Can't reach the server. Check the server URL, TLS certificate and tunnel."
                    .to_owned()
            }
            other => other.to_string(),
        }
    }

    /// Whether this is a dropped or timed-out connection.
    pub fn is_transport(&self) -> bool {
        matches!(self, Self::Transport)
    }

    pub fn unknown_outcome(&self) -> bool {
        // In particular, a gateway/request timeout does not prove rejection.
        match self {
            // A rate limit is refused before the call runs, so it proves
            // nothing was done. Only an outage or transport failure is unknown.
            Self::Coded { code, .. } if code == "composio_rate_limited" => false,
            Self::Coded { status, .. } => *status >= 500,
            _ => !matches!(
                self,
                Self::Validation(_) | Self::Rejected(_) | Self::Http(400..=407 | 409..=499)
            ),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(message) => f.write_str(message),
            Self::Rejected(message) => f.write_str(message),
            Self::Coded { message, .. } => f.write_str(message),
            Self::Http(401) => f.write_str("Your session ended. Sign in again."),
            Self::Http(403) => f.write_str(
                "Forbidden (403). Server policy or data-egress approval blocks this request.",
            ),
            Self::Http(409) => f.write_str(
                "Conflict (409). That id already exists, or the current state does not allow it.",
            ),
            Self::Http(422) => {
                f.write_str("Rejected (422). The server did not accept the request.")
            }
            Self::Http(429) => write!(
                f,
                "Too many requests right now. Trying again in {} seconds.",
                last_retry_after_secs()
            ),
            Self::Http(300..=399) => f.write_str(
                "Server redirected the request. Redirects are disabled; check the server URL.",
            ),
            Self::Http(code) => write!(
                f,
                "Server returned HTTP {code}. Check server availability or API compatibility."
            ),
            Self::Transport => f.write_str("Can't reach SeraBot right now. Retrying…"),
            Self::InvalidResponse => {
                f.write_str("Unexpected API response. Check server version and compatibility.")
            }
            Self::TooLarge => f.write_str("Server response exceeds the 2 MiB safety limit."),
        }
    }
}

impl std::error::Error for ApiError {}

/// Accept an origin, not a user-selected route. Inspect the original authority
/// before URL normalization can turn shorthand or hexadecimal IPs into loopback.
pub fn validate_endpoint(raw: &str) -> Result<Url, ApiError> {
    let invalid = ApiError::Validation(
        "Use an HTTPS server origin, or exact HTTP localhost / 127.0.0.1 / [::1]. No credentials, path, query or fragment.",
    );
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(invalid.clone());
    }
    let (scheme, rest) = raw.split_once("://").ok_or_else(|| invalid.clone())?;
    if !matches!(scheme, "http" | "https") {
        return Err(invalid.clone());
    }
    let authority = rest.split('/').next().ok_or_else(|| invalid.clone())?;
    if authority.contains('@') {
        return Err(invalid.clone());
    }
    let url = Url::parse(raw).map_err(|_| invalid.clone())?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(invalid.clone());
    }
    if scheme == "http" {
        let host = if authority.starts_with('[') {
            let end = authority.find(']').ok_or_else(|| invalid.clone())?;
            authority.get(..=end).ok_or_else(|| invalid.clone())?
        } else {
            authority.split(':').next().ok_or_else(|| invalid.clone())?
        };
        if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
            return Err(invalid.clone());
        }
    }
    Ok(url)
}

/// First valid server origin among a runtime value and a compile-time value.
/// Empty and invalid strings are skipped. Tokens are never accepted here.
pub fn resolve_server_hint(runtime: Option<&str>, compiled: Option<&str>) -> String {
    for candidate in [runtime, compiled].into_iter().flatten() {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() && validate_endpoint(trimmed).is_ok() {
            return trimmed.to_owned();
        }
    }
    String::new()
}

/// Prefill for the desktop server field.
/// `SERABOT_OWNER_API_URL` in the process environment wins; otherwise the
/// value present when this binary was compiled (CI secret of the same name).
pub fn default_server_url() -> String {
    resolve_server_hint(
        std::env::var("SERABOT_OWNER_API_URL").ok().as_deref(),
        option_env!("SERABOT_OWNER_API_URL"),
    )
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))
}

pub fn valid_provider_id(id: &str) -> bool {
    id != "auto"
        && id != "default"
        && (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A sign-in provider id: lowercase ASCII letters, digits or `-`.
pub fn valid_auth_provider_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn valid_secret_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn valid_credential(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 8_192
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

pub fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 256
        && model.trim() == model
        && !model.chars().any(char::is_control)
}

pub fn valid_token(token: &str) -> bool {
    (32..=512).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}

pub fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 8000
}

/// Specialist tools the owner may select. Mirrors the server allowlist.
/// `delegate` is orchestrator-only and is intentionally absent.
pub const SPECIALIST_TOOLS: &[&str] = &[
    "skill_list",
    "skill_search",
    "skill_load",
    "rag_search",
    "project_list",
    "project_create",
    "project_file",
    "project_check",
    "mail_send",
    "mail_list",
    "mail_read",
    "mail_folders",
    "mail_search",
    "mail_flag",
    "mail_move",
    "mail_delete",
    "mail_reply",
    "mail_draft",
    "mail_triage",
    "social_extract",
    "whatsapp_link_send",
    "whatsapp_link_reply_file",
    "whatsapp_link_chats",
    "telegram_reply_file",
    "xlsx_analyze",
    "timesheet_analyze",
    "document_index",
    "plan_update",
    "ask_user",
    "fetch_url",
    "watch_now",
    "audio_transcribe",
    "audio_understand",
    "openrouter_generate_image",
    "firecrawl_scrape",
    "firecrawl_map",
    "firecrawl_search",
    "firecrawl_crawl",
    "firecrawl_extract",
    "tavily_search",
    "elevenlabs_mcp_search_tools",
    "elevenlabs_mcp_describe_tool",
    "elevenlabs_mcp_call",
    "deck_build",
    "docx_build",
    "docx_import",
    "docx_pdf",
    "docx_inspect",
    "docx_read",
    "docx_edit",
    "research_report_build",
    "xlsx_build",
    "xlsx_import",
    "xlsx_inspect",
    "xlsx_read",
    "xlsx_edit",
    "pptx_import",
    "pptx_pdf",
    "pptx_inspect",
    "pptx_read",
    "pptx_edit",
    "pdf_inspect",
    "pdf_read",
    "pdf_edit",
    "pdf_merge",
    "pdf_split",
    "pdf_stamp",
    "pdf_forms",
    "pdf_build",
    "image_inspect",
    "image_resize",
    "image_convert",
    "image_crop",
    "image_rotate",
    "image_adjust",
    "image_compress",
    "images_to_pdf",
    "pdf_to_images",
    "telegram_send_document",
    "onedrive_upload",
    "onedrive_list",
    "onedrive_download",
    "onedrive_search",
    "onedrive_recent",
    "onedrive_info",
    "browser_navigate",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_fill_credentials",
    "browser_account_status",
    "browser_press",
    "browser_screenshot",
    "browser_close",
    "browser_tabs",
    "browser_new_tab",
    "browser_find",
    "browser_wait",
    "browser_select",
    "browser_check",
    "browser_scroll",
    "browser_hover",
    "browser_upload",
    "browser_download",
    "browser_pdf",
    "browser_dismiss_banners",
    "browser_forget_logins",
    "browser_mouse",
    "browser_drag",
    "browser_select_text",
    "browser_copy",
    "browser_dialog",
    "vault_list",
    "vault_request_secret",
    "google_drive_list",
    "google_sheets_read",
    "google_calendar_list_events",
    "calendar_events",
    "tasks_list",
    "tasks_create",
    "job_search",
    "job_dossier_checklist",
    "job_profile_get",
    "job_profile_set",
    "job_watch_now",
    "job_sources_list",
    "job_sources_set",
    "job_application_add",
    "job_application_update",
    "job_applications_list",
    "gmail_list_messages",
    "outlook_list_messages",
    "outlook_calendar_list_events",
    "notion_query_database",
    "composio_search_tools",
    "composio_connect",
    "composio_execute",
    "agentmail_inboxes_list",
    "agentmail_send",
    "suggest_marketplace_app",
    "github_search_repos",
    "github_list_issues",
    "github_get_issue",
    "github_create_issue",
    "github_comment_issue",
    "github_get_file",
    "todoist_list_tasks",
    "todoist_add_task",
    "todoist_complete_task",
    "slack_list_channels",
    "slack_read_channel",
    "slack_post_message",
    "whatsapp_phone_info",
    "whatsapp_list_templates",
    "whatsapp_send_message",
    "whatsapp_send_template",
    "exa_search",
    "exa_get_contents",
    "memory_save",
    "memory_list",
    "memory_search",
    "memory_update",
    "memory_delete",
    "ask_teammate",
    "team_ask",
    "team_reply",
    "conversation_library",
    "local_list",
    "local_search",
    "local_stat",
    "local_read",
    "local_write",
    "local_import",
    "local_export",
    "local_read_many",
    "local_extract",
    "local_brief",
];

pub const DEFAULT_SPECIALIST_TOOLS: &[&str] = &["skill_list", "skill_search", "skill_load"];

const MAX_BOT_DESCRIPTION_CHARS: usize = 2000;
const MAX_SCAFFOLD_TOOLS: usize = 64;
const MAX_SCAFFOLD_SKILLS: usize = 16;
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 500;
pub const MAX_SKILL_BODY_BYTES: usize = 96_000;
const MAX_SKILL_LIST: usize = 256;
const MAX_BOT_LIST: usize = 64;
/// Matches the server's 256-tool bot cap.
const MAX_BOT_SUMMARY_ITEMS: usize = 256;
/// Cap for every string array on a bot detail or bot config update.
pub const MAX_BOT_CONFIG_ITEMS: usize = 256;
/// Bounds for the optional instructions blob of a bot detail.
const MAX_BOT_INSTRUCTIONS_CHARS: usize = 96_000;
const MAX_BOT_INSTRUCTIONS_BYTES: usize = 512_000;
/// Usage window accepted by `GET /v1/usage`.
pub const MAX_USAGE_DAYS: u32 = 365;

/// Maximum team members a room may carry. Mirrors the server limit.
pub const MAX_TEAM_MEMBERS: usize = 5;

/// Maximum audio body accepted by `POST /v1/audio/transcribe` (20 MiB).
pub const MAX_AUDIO_BYTES: usize = 20 * 1024 * 1024;

/// Audio extensions the server accepts. Mirrors the server allowlist.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "mpeg", "ogg", "oga", "opus", "m4a", "aac", "flac", "webm",
];

/// Bot id safe to show in the fleet list or on a chat bubble.
pub fn valid_speaker(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= 64
        && first.is_ascii_lowercase()
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Pack id (`^[a-z0-9_-]{1,32}$`).
pub fn valid_pack_id(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Built-in, `custom.<slug>`, or `plugin.<slug>.<tool>` identifier allowed in bot tool lists.
pub fn valid_tool_id(name: &str) -> bool {
    if valid_speaker(name) {
        return true;
    }
    if let Some(slug) = name.strip_prefix("custom.") {
        return (2..=48).contains(&slug.len())
            && slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    }
    if let Some(rest) = name.strip_prefix("plugin.")
        && let Some((slug, tool)) = rest.split_once('.')
    {
        return !slug.is_empty()
            && !tool.is_empty()
            && name.len() <= 128
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    }
    false
}

/// Lowercase slug shared by bot ids and conversation slugs (`^[a-z][a-z0-9-]{0,31}$`).
pub fn valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    slug.len() <= 32
        && first.is_ascii_lowercase()
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn reserved_bot_id(id: &str) -> bool {
    matches!(id, "main" | "con" | "prn" | "aux" | "nul")
        || (id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

pub fn valid_bot_id(id: &str) -> bool {
    valid_slug(id) && !reserved_bot_id(id)
}

/// A team member bot id: a lowercase slug that is never `main` (the
/// orchestrator) and never a Windows device name.
pub fn valid_team_member(bot: &str) -> bool {
    valid_slug(bot) && !reserved_bot_id(bot)
}

/// Validate a team member list before it leaves the console: 1–5 unique bot
/// ids, lowercase, never `main`.
pub fn validate_team_members(members: &[String]) -> Result<(), ApiError> {
    if members.is_empty() || members.len() > MAX_TEAM_MEMBERS {
        return Err(ApiError::Validation(
            "A team needs between 1 and 5 members.",
        ));
    }
    let mut seen = HashSet::with_capacity(members.len());
    for member in members {
        if !valid_team_member(member) {
            return Err(ApiError::Validation(
                "Team members are lowercase bot ids such as analyst. main is the orchestrator and cannot be a member.",
            ));
        }
        if !seen.insert(member.as_str()) {
            return Err(ApiError::Validation(
                "Each bot can be in the team only once.",
            ));
        }
    }
    Ok(())
}

/// A room conversation id, the only kind that carries a team.
pub fn is_room_conversation(conversation: &str) -> bool {
    conversation.starts_with("room:")
}

/// A safe recording name: no path separators, no control characters, and an
/// extension the server accepts.
pub fn valid_audio_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    if name
        .chars()
        .any(|c| c.is_control() || c == '/' || c == '\\' || c == ':')
    {
        return false;
    }
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    AUDIO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
}

pub fn valid_skill_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    id.len() <= 64
        && first.is_ascii_lowercase()
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn reserved_skill_id(id: &str) -> bool {
    matches!(id, "con" | "prn" | "aux" | "nul")
        || (id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

/// Skill ids the owner may register. `main` is allowed; Windows device names are not.
pub fn valid_new_skill_id(id: &str) -> bool {
    valid_skill_id(id) && !reserved_skill_id(id)
}

pub fn valid_skill_description(text: &str) -> bool {
    let text = text.trim();
    text.chars().count() <= MAX_SKILL_DESCRIPTION_CHARS
        && !text
            .chars()
            .any(|c| c.is_control() || c == '"' || c == '\\')
}

pub fn valid_skill_body(text: &str) -> bool {
    text.len() <= MAX_SKILL_BODY_BYTES
        && !text
            .chars()
            .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
}

pub fn valid_bot_description(text: &str) -> bool {
    text.chars().count() <= MAX_BOT_DESCRIPTION_CHARS
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

/// Rules for EDITING an existing bot's tools (bot settings, config update).
///
/// Unlike [`validate_tool_list`] (new specialists), an edit may carry tools
/// the console cannot grant itself but the bot already has: `delegate` on the
/// orchestrator, or a tool whose connector is switched off (`tavily_search`).
/// Those are server-owned, so this only checks shape, count and uniqueness;
/// the server checks role and registry and stays authoritative.
pub fn validate_tool_edit(tools: &[String]) -> Result<(), ApiError> {
    if tools.len() > MAX_BOT_CONFIG_ITEMS {
        return Err(ApiError::Validation("A bot can hold at most 128 tools."));
    }
    let mut seen = HashSet::with_capacity(tools.len());
    for tool in tools {
        if !valid_tool_id(tool) {
            return Err(ApiError::Validation("A tool name is not valid."));
        }
        if !seen.insert(tool.as_str()) {
            return Err(ApiError::Validation("Each tool can be selected once."));
        }
    }
    Ok(())
}

pub fn validate_tool_list(tools: &[String]) -> Result<(), ApiError> {
    if tools.len() > MAX_SCAFFOLD_TOOLS {
        return Err(ApiError::Validation("Choose at most 64 specialist tools."));
    }
    let mut seen = HashSet::with_capacity(tools.len());
    for tool in tools {
        if tool == "delegate" {
            return Err(ApiError::Validation(
                "Specialists cannot be granted delegate.",
            ));
        }
        if !SPECIALIST_TOOLS.contains(&tool.as_str()) {
            return Err(ApiError::Validation(
                "Choose tools from the specialist list.",
            ));
        }
        if !seen.insert(tool.as_str()) {
            return Err(ApiError::Validation("Each tool can be selected once."));
        }
    }
    Ok(())
}

/// Comma- or whitespace-separated skill ids. Empty input means no skills.
pub fn parse_skill_list(raw: &str) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::new();
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        if part.is_empty() {
            continue;
        }
        if out.len() >= MAX_SCAFFOLD_SKILLS {
            return Err(ApiError::Validation("Enter at most 16 skill ids."));
        }
        if !valid_skill_id(part) {
            return Err(ApiError::Validation(
                "Skill ids are lowercase slugs such as ask.",
            ));
        }
        if out.iter().any(|id| id == part) {
            return Err(ApiError::Validation("Each skill id can be listed once."));
        }
        out.push(part.to_owned());
    }
    Ok(out)
}

/// Validate a bot config update before it leaves the console: arrays are
/// capped at [`MAX_BOT_CONFIG_ITEMS`], unique, and use the same id shapes as
/// the fleet list. Approval tools must be part of the tools when both are
/// sent together.
pub fn validate_bot_config_update(update: &BotConfigUpdate) -> Result<(), ApiError> {
    for items in [
        update.tools.as_deref(),
        update.skills.as_deref(),
        update.require_approval.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if items.len() > MAX_BOT_CONFIG_ITEMS {
            return Err(ApiError::Validation(
                "Each list can hold at most 128 entries.",
            ));
        }
        let mut seen = HashSet::with_capacity(items.len());
        for item in items {
            if !seen.insert(item.as_str()) {
                return Err(ApiError::Validation("Each entry can be listed once."));
            }
        }
    }
    if let Some(tools) = &update.tools {
        validate_tool_edit(tools)?;
    }
    if let Some(skills) = &update.skills {
        for skill in skills {
            if !valid_skill_id(skill) {
                return Err(ApiError::Validation(
                    "Skill ids are lowercase slugs such as ask.",
                ));
            }
        }
    }
    if let Some(approval) = &update.require_approval {
        for tool in approval {
            if !valid_speaker(tool) {
                return Err(ApiError::Validation(
                    "Approval tools are tool names from the specialist list.",
                ));
            }
        }
        if let Some(tools) = &update.tools
            && approval
                .iter()
                .any(|tool| !tools.iter().any(|listed| listed == tool))
        {
            return Err(ApiError::Validation(
                "Approval tools must be part of the bot's tools.",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationKind {
    Section,
    Group,
    Direct,
    Room,
}

impl ConversationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Section => "section",
            Self::Group => "group",
            Self::Direct => "direct",
            Self::Room => "room",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Section => "Section",
            Self::Group => "Folder",
            Self::Direct => "Chat",
            Self::Room => "Group chat",
        }
    }

    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::Section => "sec",
            Self::Group => "grp",
            Self::Direct => "dir",
            Self::Room => "room",
        }
    }

    pub fn accepts_turns(self) -> bool {
        matches!(self, Self::Direct | Self::Room)
    }

    pub const ALL: [Self; 4] = [Self::Section, Self::Group, Self::Direct, Self::Room];
}

pub fn conversation_node_id(kind: ConversationKind, slug: &str) -> Option<String> {
    valid_slug(slug).then(|| format!("{}:{slug}", kind.id_prefix()))
}

pub fn valid_conversation_parent(
    kind: ConversationKind,
    parent: Option<&str>,
) -> Result<(), ApiError> {
    match kind {
        ConversationKind::Section => {
            if parent.is_some() {
                return Err(ApiError::Validation("Sections cannot have a parent."));
            }
        }
        ConversationKind::Group => {
            let Some(parent) = parent.filter(|parent| !parent.is_empty()) else {
                return Err(ApiError::Validation(
                    "Groups require a section parent such as sec:finance.",
                ));
            };
            if !scoped_parent(parent, "sec") {
                return Err(ApiError::Validation(
                    "A group parent must be a section id such as sec:finance.",
                ));
            }
        }
        ConversationKind::Direct | ConversationKind::Room => {
            if let Some(parent) = parent.filter(|parent| !parent.is_empty())
                && !scoped_parent(parent, "sec")
                && !scoped_parent(parent, "grp")
            {
                return Err(ApiError::Validation(
                    "Direct and room nodes sit under a section (sec:) or group (grp:).",
                ));
            }
        }
    }
    Ok(())
}

fn scoped_parent(parent: &str, prefix: &str) -> bool {
    parent
        .split_once(':')
        .is_some_and(|(got, slug)| got == prefix && valid_slug(slug) && parent.len() <= 128)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CreatedBot {
    pub id: String,
    pub enabled: bool,
    pub role: String,
    pub live: bool,
    pub tools: Vec<String>,
    pub skills: Vec<String>,
    pub require_approval: Vec<String>,
    pub bot_file: String,
    pub prompt_file: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CreatedConversation {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub accepts_turns: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CreatedSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub file: String,
    pub live: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub pack: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BotSummary {
    pub id: String,
    pub role: String,
    pub enabled: bool,
    pub live: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    /// The shipped human title (0.23). The server already falls back to it for
    /// `display_name`, so the console shows it without this field.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    /// Version stamp of the uploaded image, when the bot has one.
    #[serde(default)]
    pub avatar_version: Option<String>,
    pub tools: Vec<String>,
    pub skills: Vec<String>,
    #[serde(default)]
    pub require_approval: Vec<String>,
    #[serde(default)]
    pub strict_tools: bool,
    #[serde(default)]
    pub packs: Vec<String>,
}

/// One shipped template on "Meet your team" (`GET /v1/bots/catalog`).
/// `installed` says whether the owner already has that bot.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ShippedBot {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub role: String,
    pub installed: bool,
    /// Whether the owner's copy is switched on. False when not installed, and
    /// for an older server that omits it.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub avatar_version: Option<String>,
    /// An opt-in bot the owner adds from the marketplace; false for the
    /// default fleet and for an older server that omits it.
    #[serde(default)]
    pub catalog_only: bool,
}

/// Full bot record from `GET /v1/bots/{id}`: profile, routing, instructions
/// and counters. Nullable fields and arrays default so an older server that
/// omits them still parses.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BotDetail {
    pub id: String,
    pub display_name: String,
    pub role: String,
    pub description: String,
    #[serde(default)]
    pub avatar: String,
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub fallback_provider: Option<String>,
    #[serde(default)]
    pub fallback_model: Option<String>,
    #[serde(default)]
    pub routing_classes: Vec<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub instructions_bytes: usize,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub require_approval: Vec<String>,
    #[serde(default)]
    pub strict_tools: bool,
    #[serde(default)]
    pub packs: Vec<String>,
    #[serde(default)]
    pub memory_count: i64,
    #[serde(default)]
    pub artifact_count: i64,
    /// The browser profile this bot uses; `None` means the default profile.
    #[serde(default)]
    pub browser_profile: Option<String>,
    /// The bot's thinking level; `None` means the model's default.
    #[serde(default)]
    pub thinking: Option<String>,
    /// Levels the bot's model accepts; empty when it has no thinking control.
    #[serde(default)]
    pub thinking_levels: Vec<String>,
    /// The bot's route chain: primary, fallbacks and auto-switch policy.
    #[serde(default)]
    pub route: Option<Box<RouteView>>,
}

/// Body of `PUT /v1/admin/bots/{id}/config`. Every field is optional; the
/// server keeps the current value when a field is absent.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct BotConfigUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_approval: Option<Vec<String>>,
}

/// Token and call counters of one usage slice.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageTotals {
    #[serde(default)]
    pub calls: i64,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
}

/// One row of a usage breakdown: `day` on a `per_day` row, `bot` on a
/// `per_bot` row, plus the counters.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageBucket {
    #[serde(default)]
    pub day: Option<String>,
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub calls: i64,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
}

/// One `per_model` row of the usage report.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageModel {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub calls: i64,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
}

/// One `tools` row of the usage report: runs of one tool.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageTool {
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub completed: i64,
    #[serde(default)]
    pub failed: i64,
}

/// Daily task quota slice on `GET /v1/usage`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageDailyTaskQuota {
    #[serde(default)]
    pub used: i64,
    #[serde(default)]
    pub limit: u64,
    #[serde(default)]
    pub near_limit: bool,
    #[serde(default)]
    pub at_limit: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageQuota {
    #[serde(default)]
    pub daily_tasks: UsageDailyTaskQuota,
}

/// Report of `GET /v1/usage?days=&bot=&conversation_id=`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct UsageReport {
    #[serde(default)]
    pub totals: UsageTotals,
    #[serde(default)]
    pub per_day: Vec<UsageBucket>,
    #[serde(default)]
    pub per_bot: Vec<UsageBucket>,
    #[serde(default)]
    pub per_model: Vec<UsageModel>,
    #[serde(default)]
    pub tools: Vec<UsageTool>,
    #[serde(default)]
    pub quota: UsageQuota,
}

/// `GET /v1/memory/settings` — provider name and Mem0 key status only.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MemorySettingsView {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub mem0: Mem0SettingsView,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Mem0SettingsView {
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub configured: bool,
}

/// Process numbers of `GET /v1/admin/status`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct HealthProcess {
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub cpu_percent: f32,
}

/// Host numbers of `GET /v1/admin/status`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct HealthHost {
    #[serde(default)]
    pub memory_total_bytes: u64,
    #[serde(default)]
    pub memory_used_bytes: u64,
    #[serde(default)]
    pub cpu_percent: f32,
    #[serde(default)]
    pub cpu_cores: u32,
}

/// The disk that holds the server's data.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct HealthDisk {
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub used_bytes: u64,
    #[serde(default)]
    pub free_bytes: u64,
}

/// One storage category (database, documents, ...).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct HealthCategory {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub files: u64,
}

/// Storage breakdown of the server's data folder.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct HealthStorage {
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub total_files: u64,
    /// True when the count was cut short, so the numbers are a minimum.
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub categories: Vec<HealthCategory>,
}

/// One member's totals: counts and sizes, never content.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct HealthUser {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conversations: i64,
    #[serde(default)]
    pub messages: i64,
    #[serde(default)]
    pub documents: i64,
    #[serde(default)]
    pub memories: i64,
    #[serde(default)]
    pub artifacts: i64,
    #[serde(default)]
    pub file_bytes: u64,
}

/// Reliability counts from `GET /v1/admin/status` (Wave C4).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ReliabilityCounts {
    #[serde(default)]
    pub scheduler_lag_routines: u64,
    #[serde(default)]
    pub scheduler_lag_max_secs: u64,
    #[serde(default)]
    pub routine_claim_failures: u64,
    #[serde(default)]
    pub source_staleness: u64,
}

/// `GET /v1/admin/status` (admin only): server health at a glance.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ServerHealth {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub reliability: ReliabilityCounts,
    #[serde(default)]
    pub uptime_secs: u64,
    #[serde(default)]
    pub process: HealthProcess,
    #[serde(default)]
    pub host: HealthHost,
    #[serde(default)]
    pub disk: Option<HealthDisk>,
    #[serde(default)]
    pub storage: HealthStorage,
    #[serde(default)]
    pub users: Vec<HealthUser>,
}
/// One conversation row from `GET /v1/conversations`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ConversationSummary {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub last_message_at: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub unread_count: i64,
    pub accepts_turns: bool,
    /// Newest user or assistant message, as a plain-text preview.
    #[serde(default)]
    pub last_message: Option<LastMessage>,
    /// Version stamp of the group image, when it has one.
    #[serde(default)]
    pub avatar_version: Option<String>,
    #[serde(default)]
    pub branched_from: Option<String>,
    #[serde(default)]
    pub branch_count: i64,
}

/// List preview of the newest message (`role`: user or assistant, `text`:
/// plain text, at most 120 characters from the server).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LastMessage {
    pub role: String,
    pub text: String,
}

impl ConversationSummary {
    pub fn display_title(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.id)
    }

    /// Legacy rows are turn-capable direct threads.
    pub fn normalized_kind(&self) -> &str {
        if self.kind == "legacy" {
            "direct"
        } else {
            &self.kind
        }
    }
}

/// One page of conversations. The cursor is opaque to the UI.
#[derive(Debug, Deserialize)]
pub struct ConversationPage {
    pub conversations: Vec<ConversationSummary>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// Operator-reviewable fact with mandatory provenance. `origin` is `explicit`
/// (the owner asked) or `extracted` (learned from a turn); `status` is
/// `active`, `superseded` or `pending`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MemoryEntry {
    pub id: String,
    pub kind: String,
    pub content: String,
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub importance: f64,
    #[serde(default)]
    pub last_recalled_at: Option<String>,
    #[serde(default)]
    pub recall_count: i64,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// One personal task of the Tasks tab (0.25.0). `status` is the Kanban
/// column: `todo`, `doing`, `done`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TaskEntry {
    pub id: String,
    pub title: String,
    pub notes: String,
    pub status: String,
    pub due: Option<String>,
    pub position: i64,
    pub remote_provider: Option<String>,
    pub remote_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Partial update for `PATCH /v1/tasks/{id}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskUpdate {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub status: Option<String>,
    pub due: Option<Option<String>>,
}

/// The account's chosen task/calendar sync provider.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TaskPrefs {
    pub sync_provider: String,
    pub updated_at: String,
}

/// Sync sign-in state per provider family.
#[derive(Clone, Debug, Deserialize)]
pub struct TaskSyncStatus {
    pub prefs: TaskPrefs,
    pub signed_in: BTreeMap<String, bool>,
}

/// One calendar event from the chosen calendar provider (read-only).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TaskEvent {
    pub id: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub provider: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TaskCalendarWarning {
    pub provider: String,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub hint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskCalendarResult {
    pub events: Vec<TaskEvent>,
    pub warnings: Vec<TaskCalendarWarning>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SyncReport {
    pub imported: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub pushed: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TaskSyncReport {
    pub provider: String,
    pub report: SyncReport,
}

/// Counts shown in the Memory page header (`GET /v1/memories/stats`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MemoryStatsView {
    #[serde(default)]
    pub active: i64,
    #[serde(default)]
    pub by_origin: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub by_status: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub last_extraction_at: Option<String>,
}

/// Presence-only secret status. Values never appear in API responses.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SecretStatus {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub configured: bool,
}

/// Whether the signed-in account can use a provider, from `GET /v1/providers`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CredentialState {
    /// The account has a key, or an admin grant, it can use.
    #[serde(default)]
    pub configured: bool,
    /// The key is the account's own (not a grant).
    #[serde(default)]
    pub own: bool,
    #[serde(default)]
    pub granted: bool,
}

/// Read-only provider view from `GET /v1/providers`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ProviderStatus {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub routing_classes: Vec<String>,
    #[serde(default)]
    pub data_egress_approved: bool,
    #[serde(default)]
    pub catalog_fetch: bool,
    #[serde(default)]
    pub catalog_verified: bool,
    #[serde(default)]
    pub managed: bool,
    /// `oauth` for providers that sign in through a browser, else `api_key`.
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretStatus>,
    /// How the last live model fetch went for this account: `ok`,
    /// `key_rejected`, `unreachable` or `unchecked`.
    #[serde(default)]
    pub status: String,
    /// `live` (the provider's own list) or `fallback` (the allowlist).
    #[serde(default)]
    pub model_source: String,
    #[serde(default)]
    pub model_count: usize,
    #[serde(default)]
    pub credential: CredentialState,
    /// The member's own accounts for this provider (keys and sign-ins),
    /// never a secret.
    #[serde(default)]
    pub accounts: Vec<ProviderAccount>,
    /// Sign-in flows the page may offer: `pkce` and/or `device`. Empty for a
    /// key-only provider.
    #[serde(default)]
    pub signin: Vec<String>,
    /// A plain-words risk the page shows beside a plan sign-in.
    #[serde(default)]
    pub signin_risk: Option<String>,
    /// Why a plan sign-in is not offered: `off` (the operator turned it off)
    /// or `admin_only` (Claude's, to a member). `None` when it is offered or
    /// the provider has none. Older servers never send it.
    #[serde(default)]
    pub plan_signin: Option<String>,
    /// What the server still lacks for this provider's sign-in to work:
    /// `client_secret` (Antigravity's Google client secret). `None` when ready.
    #[serde(default)]
    pub signin_setup: Option<String>,
    /// The console saved a newer copy of this provider than the one bots use;
    /// a server restart applies it.
    #[serde(default)]
    pub pending_restart: bool,
    /// Set by the console, not the server: this is the account's default
    /// provider (its chosen route, else the server default).
    #[serde(skip)]
    pub is_default: bool,
    #[serde(skip)]
    pub default_model: Option<String>,
}

/// Result of `POST /v1/providers/{id}/test`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ProviderTest {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub model_count: usize,
}

/// What a provider reported about an account, already masked by the server
/// (`p***@example.com`). Nothing here is a secret.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct AccountIdentity {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub org: Option<String>,
}

/// One of the member's accounts for a provider: `accounts[]` of
/// `GET /v1/providers`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ProviderAccount {
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// `api_key`, `oauth`, `device` or `minted`.
    #[serde(default)]
    pub auth_kind: String,
    /// `ok`, `needs_reauth`, `rate_limited`, `quota_exhausted` or `disabled`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub weight: i64,
    #[serde(default)]
    pub identity: AccountIdentity,
    /// The provider's last quota reading, when it gave one.
    #[serde(default)]
    pub quota: Option<serde_json::Value>,
    #[serde(default)]
    pub cooldown_until: Option<String>,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

/// Reply of `POST /v1/providers/{id}/accounts`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct AccountAdded {
    pub id: String,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub verified: bool,
}

/// Body of `PATCH /v1/providers/{id}/accounts/{aid}`. Only what is set is sent.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct AccountPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
}

/// First leg of `POST /v1/providers/{id}/signin/start`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SigninStarted {
    pub flow_id: String,
    /// `pkce` or `device`.
    pub flow: String,
    pub url: String,
    pub expires_in: u64,
    /// The one-time code the member types on the provider page (device only).
    #[serde(default)]
    pub user_code: Option<String>,
    /// Seconds between status polls the provider asks for (device only).
    #[serde(default)]
    pub interval: Option<u64>,
    #[serde(default)]
    pub state: Option<String>,
    /// Claude Agent SDK gateway: the manual page, whose last step shows a
    /// `code#state` to paste.
    #[serde(default)]
    pub manual_url: Option<String>,
    /// Claude Agent SDK gateway: the loopback port and path `claude auth
    /// login` redirects to, so the desktop can catch the redirect when the
    /// gateway runs on another machine.
    #[serde(default)]
    pub callback_port: Option<u16>,
    #[serde(default)]
    pub callback_path: Option<String>,
}

/// Reply of `POST /v1/providers/{id}/signin/complete`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SigninDone {
    pub account_id: String,
    #[serde(default)]
    pub created: bool,
}

/// Reply of `GET /v1/providers/{id}/signin/{flow_id}`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SigninStatus {
    /// `pending`, `ok`, `denied` or `expired`.
    pub status: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Reply of `GET /v1/providers/{id}/gateway-status`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GatewayStatusResponse {
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub token_configured: bool,
    #[serde(default)]
    pub cli_installed: bool,
    /// `null` when the gateway did not answer.
    #[serde(default, deserialize_with = "null_as_false")]
    pub default_cli_login: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// Why the server could not start the service.
    #[serde(default)]
    pub start_error: Option<String>,
    /// The server's own package install: `ready`, `installing` or `failed`.
    #[serde(default)]
    pub install_state: Option<String>,
    #[serde(default)]
    pub install_message: Option<String>,
}

fn null_as_false<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Option::<bool>::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// Reply of `POST /v1/providers/{id}/gateway-token`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GatewayTokenResponse {
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub configured: bool,
    #[serde(default)]
    pub startup_command: Option<String>,
}

/// One entry of a bot route: a provider, a model, an optional thinking level
/// and an optional account (`None` means "any of the member's accounts").
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteEntry {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// When a turn may move to another account, model or provider.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct FailoverPolicy {
    #[serde(default = "policy_on")]
    pub enabled: bool,
    #[serde(default = "policy_on")]
    pub switch_account_first: bool,
    #[serde(default = "policy_switches")]
    pub max_switches: u8,
    #[serde(default)]
    pub allow_cross_provider: bool,
}

fn policy_on() -> bool {
    true
}

fn policy_switches() -> u8 {
    3
}

impl Default for FailoverPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            switch_account_first: true,
            max_switches: 3,
            allow_cross_provider: false,
        }
    }
}

/// One recorded route switch (`route_events`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RouteSwitch {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub from_provider: Option<String>,
    #[serde(default)]
    pub from_model: Option<String>,
    #[serde(default)]
    pub from_account: Option<String>,
    #[serde(default)]
    pub to_provider: Option<String>,
    #[serde(default)]
    pub to_model: Option<String>,
    #[serde(default)]
    pub to_account: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub created_at: String,
}

/// Where a call for a bot would start now.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct EffectiveRoute {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub thinking: Option<String>,
}

/// A bot's route as the server shows it (`route` of `GET /v1/bots/{id}`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RouteView {
    #[serde(default)]
    pub route: Option<RouteEntry>,
    #[serde(default)]
    pub fallbacks: Vec<RouteEntry>,
    #[serde(default)]
    pub failover: FailoverPolicy,
    #[serde(default)]
    pub effective: Option<EffectiveRoute>,
    #[serde(default)]
    pub last_switch: Option<RouteSwitch>,
}

/// Body of `PUT /v1/bots/{id}/route`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RouteUpdate {
    /// `None` is sent as `null`: follow the account's default route.
    pub route: Option<RouteEntry>,
    pub fallbacks: Vec<RouteEntry>,
    pub failover: FailoverPolicy,
}

/// Reply of `GET /v1/route-events`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RouteEvents {
    #[serde(default)]
    pub events: Vec<RouteSwitch>,
    /// The asked-for bot's chain, when one was named and is loaded.
    #[serde(default)]
    pub chain: Option<Box<RouteView>>,
}

/// Read-only connector view from `GET /v1/connectors`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ConnectorStatus {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub api_base: Option<String>,
    #[serde(default)]
    pub default_inbox_id: Option<String>,
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretStatus>,
    /// OAuth sign-in details when the server offers them.
    #[serde(default)]
    pub oauth: Option<ConnectorOauth>,
    /// Per-user connectors (OneDrive): whether the acting user has connected
    /// their own account. `None` for server-wide connectors.
    #[serde(default)]
    pub connected: Option<bool>,
    /// Per-user products (Outlook, Google, Notion): this account's own state.
    #[serde(default)]
    pub personal: Option<PersonalStatus>,
    /// Composio: the kind of key saved (`project`, `user` or `consumer`).
    #[serde(default)]
    pub key_kind: Option<String>,
}

/// One account's state for a per-user connector (`personal` in the list).
///
/// `state` is `not_set_up` (an admin has to configure the provider),
/// `ready` (this account can connect) or `connected`. Links and help text
/// are fixed in the console, never taken from the server.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct PersonalStatus {
    pub state: String,
    #[serde(default)]
    pub account: Option<String>,
    /// Short admin-facing note, shown when `state` is `not_set_up`.
    #[serde(default)]
    pub hint: Option<String>,
    /// How this account can connect: `oauth` and/or `token`.
    #[serde(default)]
    pub methods: Vec<String>,
    /// The redirect address an admin registers with the provider.
    #[serde(default)]
    pub redirect_uri: Option<String>,
    /// `google` when an admin can set the provider up from the console.
    #[serde(default)]
    pub admin_setup: Option<String>,
}

/// OAuth sign-in metadata for a connector (ElevenLabs CIMD flow).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ConnectorOauth {
    pub client_id: String,
    #[serde(default)]
    pub authorize_url: Option<String>,
    #[serde(default)]
    pub cimd_path: Option<String>,
    #[serde(default)]
    pub callback_uri: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// Security mode for native SMTP/IMAP mail connections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailSecurity {
    #[default]
    StartTls,
    Ssl,
    None,
}

impl MailSecurity {
    pub const ALL: [Self; 3] = [Self::StartTls, Self::Ssl, Self::None];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StartTls => "starttls",
            Self::Ssl => "ssl",
            Self::None => "none",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StartTls => "STARTTLS",
            Self::Ssl => "SSL / TLS",
            Self::None => "None (local only)",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ssl" => Self::Ssl,
            "none" => Self::None,
            _ => Self::StartTls,
        }
    }
}

/// One connected mailbox in `GET /v1/mail`'s `accounts` list (0.74.4);
/// `account` is empty for the default mailbox. Never carries a password.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailAccountStatus {
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub smtp_host: Option<String>,
    #[serde(default)]
    pub smtp_port: Option<u16>,
    #[serde(default)]
    pub smtp_security: Option<MailSecurity>,
    #[serde(default)]
    pub imap_host: Option<String>,
    #[serde(default)]
    pub imap_port: Option<u16>,
    #[serde(default)]
    pub imap_security: Option<MailSecurity>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub from_name: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub signature_html: Option<String>,
    #[serde(default)]
    pub signature_logo_hash: Option<String>,
}

/// Alias for `MailAccountStatus` (0.74.13).
pub type MailAccountSummary = MailAccountStatus;

/// `GET /v1/mail`: per-user SMTP/IMAP connection status (never returns password).
/// The top-level fields describe the default mailbox; `accounts` lists every
/// connected mailbox (default + named `mail.<label>` accounts, 0.74.4).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailStatus {
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub smtp_host: Option<String>,
    #[serde(default)]
    pub imap_host: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub from_name: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub accounts: Vec<MailAccountStatus>,
}

/// Body of `POST /v1/mail/connect`. Password is wiped when dropped.
#[derive(Clone, Serialize)]
pub struct MailConnectRequest {
    /// Named account label (0.74.4); omitted means the default mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: MailSecurity,
    pub username: String,
    pub password: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: MailSecurity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Signature appended to every sent message (0.74.5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// Body of `PUT /v1/mail/identity` (0.74.42).
#[derive(Clone, Debug, Serialize)]
pub struct MailIdentityRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

/// Reply of `PUT /v1/mail/identity` (0.74.42).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailIdentityResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub from_name: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub formatted_from: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailDeliverabilityCheckItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub fix: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailDeliverabilityReport {
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub formatted_from: String,
    #[serde(default)]
    pub is_hostinger: bool,
    #[serde(default)]
    pub score: u8,
    #[serde(default)]
    pub grade: String,
    #[serde(default)]
    pub checks: Vec<MailDeliverabilityCheckItem>,
    #[serde(default)]
    pub recommendations: Vec<String>,
}

impl Drop for MailConnectRequest {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// Outcome of the live SMTP or IMAP probe inside `POST /v1/mail/connect`.
/// Server returns `"ok"` or `{"error": "..."}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailProbeOutcome {
    Ok,
    Error(String),
}

impl<'de> Deserialize<'de> for MailProbeOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.as_str() == Some("ok") {
            return Ok(Self::Ok);
        }
        if let Some(err) = value.get("error").and_then(|v| v.as_str()) {
            return Ok(Self::Error(err.to_owned()));
        }
        if let Some(s) = value.as_str() {
            return Ok(Self::Error(s.to_owned()));
        }
        Ok(Self::Error("Test failed".to_owned()))
    }
}

/// Reply of `POST /v1/mail/connect`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MailConnectResponse {
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub smtp_host: Option<String>,
    #[serde(default)]
    pub imap_host: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    pub smtp_test: MailProbeOutcome,
    pub imap_test: MailProbeOutcome,
}

/// Reply of `DELETE /v1/mail`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailDisconnectResponse {
    #[serde(default)]
    pub connected: bool,
}

/// One social platform entry returned by `GET /v1/browser/social/status`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SocialPlatformInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, alias = "login_url")]
    pub url: String,
    #[serde(default)]
    pub domain: String,
    /// `signed_in`, `needs_you`, `refused` or `unknown` (0.74.38); older
    /// servers send nothing.
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub checked_at: Option<String>,
}

/// The sites a person signs in to in the server browser. Google (and YouTube)
/// refuse it and go through the Google connector instead.
pub const SOCIAL_SITES: [(&str, &str, &str, &str); 4] = [
    (
        "linkedin",
        "LinkedIn",
        "https://www.linkedin.com/login",
        "linkedin.com",
    ),
    (
        "instagram",
        "Instagram",
        "https://www.instagram.com/accounts/login/",
        "instagram.com",
    ),
    ("x", "X", "https://x.com/i/flow/login", "x.com"),
    (
        "facebook",
        "Facebook",
        "https://www.facebook.com/login",
        "facebook.com",
    ),
];

/// The four sites in a fixed order, with whatever the server said about each.
/// Anything else it lists is left out.
pub fn social_platforms(reported: &[SocialPlatformInfo]) -> Vec<SocialPlatformInfo> {
    SOCIAL_SITES
        .iter()
        .map(|(id, name, url, domain)| {
            let found = reported.iter().find(|p| p.id == *id);
            let mut platform = found.cloned().unwrap_or_default();
            platform.id = (*id).to_owned();
            for (field, fallback) in [
                (&mut platform.name, name),
                (&mut platform.url, url),
                (&mut platform.domain, domain),
            ] {
                if field.trim().is_empty() {
                    *field = (*fallback).to_owned();
                }
            }
            platform
        })
        .collect()
}

/// How a site's card reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocialState {
    SignedIn,
    NeedsYou,
    Refused,
    Unknown,
}

impl SocialState {
    pub fn of(platform: &SocialPlatformInfo) -> Self {
        match platform.state.as_deref() {
            Some("signed_in") => Self::SignedIn,
            Some("needs_you") => Self::NeedsYou,
            Some("refused") => Self::Refused,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SignedIn => "Signed in",
            Self::NeedsYou => "Needs you",
            Self::Refused => "Refused",
            Self::Unknown => "Not checked",
        }
    }

    /// What the card's button does.
    pub fn action(self) -> &'static str {
        match self {
            Self::SignedIn => "Open",
            Self::NeedsYou => "Finish sign-in",
            Self::Refused => "Try again",
            Self::Unknown => "Sign in / Open",
        }
    }
}

/// Status of the persistent `social` browser profile (`GET /v1/browser/social/status`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SocialBrowserStatus {
    #[serde(default, alias = "profile_id")]
    pub profile: String,
    #[serde(default)]
    pub profile_exists: bool,
    #[serde(default, alias = "active")]
    pub session_active: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub assigned_bots: Vec<String>,
    #[serde(default)]
    pub platforms: Vec<SocialPlatformInfo>,
}

/// One attachment of a read mail message (`GET /v1/mail/messages/{uid}`, 0.74.5).
/// `data_base64` is only present for small attachments.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailAttachmentInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: usize,
    #[serde(default)]
    pub data_base64: Option<String>,
}

/// OneDrive mirror status in `GET /v1/library` (0.74.8).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct LibraryOnedriveStatus {
    #[serde(default)]
    pub mirror: bool,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub connected: bool,
}

/// `GET /v1/library`: the member's Library (0.74.8) — every file a bot made
/// in any of the member's chats plus the member's own uploads, and the
/// OneDrive mirror status for this account.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct LibraryStatus {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub onedrive: LibraryOnedriveStatus,
    #[serde(default)]
    pub items: Vec<crate::bot_library::LibraryItem>,
}

/// Reply of `POST /v1/library/upload` (0.74.8).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct LibraryUploadReply {
    #[serde(default)]
    pub item: Option<crate::bot_library::LibraryItem>,
    /// Best-effort mirror outcome: "uploaded", "off", a not-connected note,
    /// or "failed: …".
    #[serde(default)]
    pub onedrive: String,
}

// ------------------------------------------------------- collections (0.75.4) --
// Document collections & verifiable inline citations (Pillar 2). Every route is
// scoped to the acting user on the server; these types mirror the JSON the
// server sends. All strings arrive bounded by the server, and are only ever
// rendered as plain text nodes, never as HTML.

/// One document collection (`GET /v1/collections`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct DocCollection {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub document_count: i64,
}

/// One document membership row inside a collection
/// (`GET /v1/collections/{id}/documents`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CollectionMember {
    #[serde(default)]
    pub collection_id: String,
    #[serde(default)]
    pub document_id: String,
    #[serde(default)]
    pub added_at: String,
    #[serde(default)]
    pub document_title: String,
}

/// One bot-to-collection assignment (`GET /v1/collections/{id}/bots/{bot}`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BotCollectionAssignment {
    #[serde(default)]
    pub bot_name: String,
    #[serde(default)]
    pub collection_id: String,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub added_at: String,
    #[serde(default)]
    pub collection_name: String,
}

/// One indexed RAG document (`GET /v1/documents`). Its `sha256` is the content
/// hash of the source file — the same hash a Library item carries as its `id`,
/// which is how a library file is matched to its indexed document.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct IndexedDocument {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub pages: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub chunk_count: i64,
}

/// One chunk resolved for a citation (`GET /v1/documents/{id}/chunks/{idx}`),
/// with its surrounding context, page number and the document's source hash so
/// the quote can be verified against the original.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct DocumentChunk {
    #[serde(default)]
    pub document_id: String,
    #[serde(default)]
    pub document_title: String,
    #[serde(default)]
    pub document_sha256: String,
    #[serde(default)]
    pub chunk_id: String,
    #[serde(default)]
    pub chunk_idx: i64,
    #[serde(default)]
    pub page: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub preceding_text: String,
    #[serde(default)]
    pub following_text: String,
    #[serde(default)]
    pub total_chunks: i64,
}

/// `GET /v1/collections` reply envelope.
#[derive(Clone, Debug, Default, Deserialize)]
struct CollectionsReply {
    #[serde(default)]
    collections: Vec<DocCollection>,
}

/// `GET /v1/documents` reply envelope.
#[derive(Clone, Debug, Default, Deserialize)]
struct IndexedDocumentsReply {
    #[serde(default)]
    documents: Vec<IndexedDocument>,
}

/// `GET /v1/collections/{id}/documents` reply envelope.
#[derive(Clone, Debug, Default, Deserialize)]
struct CollectionDocumentsReply {
    #[serde(default)]
    documents: Vec<CollectionMember>,
}

/// `GET /v1/collections/{id}/bots/{bot}` reply envelope.
#[derive(Clone, Debug, Default, Deserialize)]
struct BotCollectionsReply {
    #[serde(default)]
    assignments: Vec<BotCollectionAssignment>,
}

/// `GET /v1/documents/{id}/chunks/{idx}` reply envelope.
#[derive(Clone, Debug, Default, Deserialize)]
struct DocumentChunkReply {
    #[serde(default)]
    chunk: DocumentChunk,
}

/// One slide from `GET /v1/library/preview-doc` (0.74.9).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct LibraryDocSlide {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// One sheet from `GET /v1/library/preview-doc` (0.74.9).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct LibraryDocSheet {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub rows: Vec<Vec<String>>,
}

/// Most slides kept from one deck preview.
pub const MAX_DOC_SLIDES: usize = 200;
/// Most sheets kept from one workbook preview.
pub const MAX_DOC_SHEETS: usize = 32;
/// Most rows kept per sheet.
pub const MAX_DOC_ROWS_PER_SHEET: usize = 100;
/// Most cells kept per row.
pub const MAX_DOC_CELLS_PER_ROW: usize = 24;
/// Longest cell text kept (chars).
pub const MAX_DOC_CELL_CHARS: usize = 2_000;
/// Longest slide text kept (chars).
pub const MAX_DOC_SLIDE_CHARS: usize = 8_000;
/// Longest slide title / sheet name kept (chars).
pub const MAX_DOC_TITLE_CHARS: usize = 500;
/// Largest thumbnail body accepted (bytes).
pub const MAX_THUMBNAIL_BYTES: u64 = 2 * 1024 * 1024;

/// `GET /v1/library/preview-doc` (0.74.9): extracted text of a deck or a
/// workbook — `{kind, slide_count, slides:[{slide,title,text}], truncated}`
/// for `kind=pptx`, `{kind, sheet_count, sheets:[{name, rows:[[cell,...]]}],
/// truncated}` for `kind=xlsx`.
/// Extracted text is untrusted data: it is only ever rendered as plain text
/// nodes, never as HTML, and it is bounded here before any UI sees it.
///
/// Server shape (verified against the server agent's implementation):
/// slides carry their number under `slide` (not `index`), the totals arrive
/// as `slide_count` / `sheet_count` (the lists themselves are capped — 50
/// slides, 5 sheets, 20 rows × 20 columns), and `truncated` says whether
/// any cap cut something off.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct LibraryDocPreview {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub slide_count: Option<usize>,
    #[serde(default)]
    pub sheet_count: Option<usize>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub slides: Vec<LibraryDocSlide>,
    #[serde(default)]
    pub sheets: Vec<LibraryDocSheet>,
}

/// Drop control characters (except `\n` and `\t`) and cap length.
fn clean_doc_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(max_chars)
        .collect()
}

impl LibraryDocPreview {
    /// Parse the server shape, refusing anything that is not a `pptx` or
    /// `xlsx` preview, and bound every string and collection first. Sheet
    /// cells arrive as JSON values (strings, numbers, booleans, null), so
    /// they are stringified here instead of requiring string cells.
    pub fn parse(value: &serde_json::Value) -> Option<Self> {
        let kind = value
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .filter(|kind| matches!(kind.as_str(), "pptx" | "xlsx"))?;
        let slide_count = value
            .get("slide_count")
            .and_then(serde_json::Value::as_u64)
            .map(|n| n as usize);
        let sheet_count = value
            .get("sheet_count")
            .and_then(serde_json::Value::as_u64)
            .map(|n| n as usize);
        let truncated = value
            .get("truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let mut slides = Vec::new();
        if let Some(raw) = value.get("slides").and_then(serde_json::Value::as_array) {
            for (idx, slide) in raw.iter().enumerate() {
                if slides.len() >= MAX_DOC_SLIDES {
                    break;
                }
                let index = slide
                    .get("slide")
                    .or_else(|| slide.get("index"))
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(idx + 1);
                let title = slide
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .map(|title| clean_doc_text(title.trim(), MAX_DOC_TITLE_CHARS))
                    .filter(|title| !title.is_empty());
                let text = slide
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .map(|text| clean_doc_text(text, MAX_DOC_SLIDE_CHARS))
                    .unwrap_or_default();
                slides.push(LibraryDocSlide { index, title, text });
            }
        }
        let mut sheets = Vec::new();
        if let Some(raw) = value.get("sheets").and_then(serde_json::Value::as_array) {
            for (idx, sheet) in raw.iter().enumerate() {
                if sheets.len() >= MAX_DOC_SHEETS {
                    break;
                }
                let name = sheet
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(|name| clean_doc_text(name.trim(), MAX_DOC_TITLE_CHARS))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("Sheet {}", idx + 1));
                let mut rows = Vec::new();
                if let Some(raw_rows) = sheet.get("rows").and_then(serde_json::Value::as_array) {
                    for raw_row in raw_rows.iter() {
                        if rows.len() >= MAX_DOC_ROWS_PER_SHEET {
                            break;
                        }
                        let Some(cells) = raw_row.as_array() else {
                            continue;
                        };
                        let row: Vec<String> = cells
                            .iter()
                            .take(MAX_DOC_CELLS_PER_ROW)
                            .map(|cell| match cell {
                                serde_json::Value::Null => String::new(),
                                serde_json::Value::String(text) => {
                                    clean_doc_text(text, MAX_DOC_CELL_CHARS)
                                }
                                serde_json::Value::Number(number) => number.to_string(),
                                serde_json::Value::Bool(flag) => flag.to_string(),
                                other => clean_doc_text(&other.to_string(), MAX_DOC_CELL_CHARS),
                            })
                            .collect();
                        rows.push(row);
                    }
                }
                sheets.push(LibraryDocSheet { name, rows });
            }
        }
        Some(Self {
            kind,
            slide_count,
            sheet_count,
            truncated,
            slides,
            sheets,
        })
    }
}

/// One mail message as returned by `GET /v1/mail/messages*` (0.74.1, attachments 0.74.5, HTML 0.74.13).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailMessageInfo {
    #[serde(default)]
    pub uid: u32,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub body_html: Option<String>,
    #[serde(default)]
    pub has_remote_images: bool,
    #[serde(default)]
    pub attachments: Vec<MailAttachmentInfo>,
    /// 0.74.14: Cc, conversation fields, list snippet and unsubscribe targets.
    #[serde(default)]
    pub cc: String,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub in_reply_to: String,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub has_attachments: bool,
    #[serde(default)]
    pub thread_key: String,
    #[serde(default)]
    pub unsubscribe: Option<MailUnsubscribeInfo>,
}

/// `List-Unsubscribe` targets of a message (0.74.14). `mailto` is sent by the
/// server on request; `url` is only ever opened in the user's browser.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailUnsubscribeInfo {
    #[serde(default)]
    pub mailto: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub one_click: bool,
}

/// A snoozed message (0.74.14).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailSnoozeItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub account_label: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub uid: u32,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub from_addr: String,
    #[serde(default)]
    pub wake_at: i64,
    #[serde(default)]
    pub created_at: i64,
}

/// One recipient suggestion from `GET /v1/mail/contacts` (0.74.14).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailContact {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub uses: i64,
    #[serde(default)]
    pub last_used: i64,
}

/// A saved mail search (0.74.14).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SavedMailSearch {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub created_at: i64,
}

/// Where `POST /v1/mail/drafts` stored the draft (0.74.14).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct MailDraftSaved {
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub uid: Option<u32>,
}

/// Request body for `POST /v1/mail/messages/{uid}/snooze` (0.74.14).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailSnoozeRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub folder: String,
    pub wake_at: i64,
    pub subject: String,
    pub from: String,
}

/// Request body for `POST /v1/mail/drafts` (0.74.14).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailDraftRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace_uid: Option<u32>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_html: Option<String>,
}

/// Alias matching the 0.74.12 mail workspace API.
pub type MailMessage = MailMessageInfo;

/// Alias matching the 0.74.13 mail detail API.
pub type MailMessageDetail = MailMessageInfo;

/// Request body for `POST /v1/mail/messages/{uid}/flag`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailFlagRequest {
    pub folder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flagged: Option<bool>,
}

/// Request body for `POST /v1/mail/messages/{uid}/move`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailMoveRequest {
    pub folder: String,
    pub dest: String,
}

/// Request body for `POST /v1/mail/send`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailSendRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub to: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_html: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifact_hashes: Vec<String>,
}

/// Request body for `PUT /v1/mail/signature` (0.74.13).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailUpdateSignatureRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub signature: String,
    pub signature_html: Option<String>,
    pub signature_logo_hash: Option<String>,
}

fn deserialize_id_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        _ => Ok(String::new()),
    }
}

/// Scheduled email item returned by `GET /v1/mail/scheduled` and `POST /v1/mail/schedule` (0.74.13).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ScheduledMailItem {
    #[serde(default, deserialize_with = "deserialize_id_string")]
    pub id: String,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub body_html: Option<String>,
    #[serde(default)]
    pub send_at: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub sent_at: Option<i64>,
}

/// Request body for `POST /v1/mail/schedule` (0.74.13).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailScheduleRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub to: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_html: Option<String>,
    pub send_at: i64,
    /// `undo` for the short hold behind Undo send; omitted for Send later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Library files to send with the message (0.74.15).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachment_hashes: Vec<String>,
}

/// Request body for `PATCH /v1/mail/scheduled/{id}` (0.74.13).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MailRescheduleRequest {
    pub send_at: i64,
}

fn is_loopback_mail_host(host: &str) -> bool {
    matches!(host.trim(), "127.0.0.1" | "::1" | "localhost")
}

/// Validate mail credentials locally before sending.
/// When `is_update` is true, an empty password is allowed so the server reuses
/// the saved sealed password for that mailbox.
pub fn validate_mail_connect_with_mode(
    req: &MailConnectRequest,
    is_update: bool,
) -> Result<(), ApiError> {
    if let Some(account) = req
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let valid = account.len() <= 24
            && account
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'));
        if !valid {
            return Err(ApiError::Validation(
                "Account name must be 1-24 chars: lowercase letters, digits, '-' or '_'.",
            ));
        }
    }
    for (label, host) in [
        ("SMTP host", req.smtp_host.trim()),
        ("IMAP host", req.imap_host.trim()),
    ] {
        if host.is_empty()
            || host.len() > 253
            || host.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(ApiError::Validation(if label == "SMTP host" {
                "Enter a valid SMTP host name."
            } else {
                "Enter a valid IMAP host name."
            }));
        }
    }
    if req.smtp_port == 0 || req.imap_port == 0 {
        return Err(ApiError::Validation("Ports must be between 1 and 65535."));
    }
    if req.smtp_security == MailSecurity::None && !is_loopback_mail_host(&req.smtp_host) {
        return Err(ApiError::Validation(
            "Plain SMTP is only allowed for localhost; choose STARTTLS or SSL.",
        ));
    }
    if req.imap_security == MailSecurity::None && !is_loopback_mail_host(&req.imap_host) {
        return Err(ApiError::Validation(
            "Plain IMAP is only allowed for localhost; choose SSL or STARTTLS.",
        ));
    }
    let user = req.username.trim();
    if user.is_empty() || user.len() > 256 || user.chars().any(char::is_control) {
        return Err(ApiError::Validation(
            "Enter your email address or mailbox username.",
        ));
    }
    if (!is_update && req.password.is_empty()) || req.password.len() > 1024 {
        return Err(ApiError::Validation(
            "Password must be 1 to 1024 characters.",
        ));
    }
    if let Some(from) = &req.from {
        let from = from.trim();
        if !from.is_empty()
            && (from.len() > 256
                || from
                    .chars()
                    .any(|c| c == '\r' || c == '\n' || c.is_control()))
        {
            return Err(ApiError::Validation("Enter a valid From address."));
        }
    }
    if let Some(sig) = req
        .signature
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && (sig.chars().count() > 4096
            || sig
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'))
    {
        return Err(ApiError::Validation(
            "Signature must be at most 4096 characters without control characters.",
        ));
    }
    Ok(())
}

/// Validate mail credentials locally before sending (new mailbox: password required).
pub fn validate_mail_connect(req: &MailConnectRequest) -> Result<(), ApiError> {
    validate_mail_connect_with_mode(req, false)
}

/// One hit from `GET /v1/conversations/search`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ConversationSearchHit {
    pub conversation_id: String,
    #[serde(default)]
    pub bot: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Default, Deserialize)]
struct ConversationSearchResponse {
    #[serde(default)]
    hits: Vec<ConversationSearchHit>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NewProvider {
    pub id: String,
    pub kind: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub api_key_secret: String,
    #[serde(default)]
    pub catalog_fetch: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// The OAuth client secret of a sign-in provider (Antigravity). Stored in
    /// the server's encrypted store and never shown again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_client_secret: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ConnectorUpdate {
    pub enabled: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AudioUpdate {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcription_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub understanding_model: Option<String>,
}

/// `GET /v1/settings/voice`: readiness for speech-to-text, text-to-speech,
/// and OCR, plus the default reply mode. No secret ever appears here.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct VoiceSettings {
    #[serde(default)]
    pub stt: VoiceModelStatus,
    #[serde(default)]
    pub tts: VoiceSpeechStatus,
    #[serde(default)]
    pub ocr: VoiceModelStatus,
    #[serde(default)]
    pub reply_mode: String,
    #[serde(default)]
    pub max_speech_chars: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct VoiceModelStatus {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct VoiceSpeechStatus {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub voice_id: String,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub detail: Option<String>,
}

/// `PUT /v1/settings/voice`. Every field is optional so a partial save keeps
/// the rest.
#[derive(Clone, Debug, Default, Serialize)]
pub struct VoiceUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speech_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_model: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct BotProfileUpdate {
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub avatar: String,
}

/// First leg of `POST /v1/admin/providers/{id}/oauth/start`.
#[derive(Clone, Debug, Deserialize)]
pub struct OAuthStart {
    pub flow: String,
    pub url: String,
    /// One-time code the owner types on the provider page (device flow only).
    #[serde(default)]
    pub code: Option<String>,
}

/// Result of `POST /v1/admin/connectors/{id}/test`: a bounded, read-only probe.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ConnectorTestResult {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AdminAck {
    #[serde(default)]
    pub saved: bool,
    #[serde(default)]
    pub restart_required: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AdminRestart {
    #[serde(default)]
    pub restarting: bool,
}

/// The signed-in user: `GET /v1/me` and the `user` of a handoff response.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct AuthUser {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub role: String,
    /// When this session now ends. The server renews sessions while they are
    /// in use, so this moves forward; absent on older servers.
    #[serde(default)]
    pub session_expires_at: Option<String>,
}

impl AuthUser {
    /// The name to show: the display name, else the email, else a plain label.
    pub fn label(&self) -> String {
        if !self.display_name.trim().is_empty() {
            self.display_name.trim().to_owned()
        } else if !self.email.trim().is_empty() {
            self.email.trim().to_owned()
        } else {
            "Signed in".to_owned()
        }
    }
}

/// A finished native sign-in: the session token and the user it belongs to.
/// The token is a secret; this type has no `Debug` and no `Clone`.
pub struct SignedIn {
    pub token: SecretString,
    pub expires_at: Option<String>,
    pub user: AuthUser,
}

/// The loopback-handoff parameters of one native sign-in
/// (see `docs/specs/native-signin-contract.md`).
pub struct HandoffStart<'a> {
    /// `http://127.0.0.1:<port>/auth-done`.
    pub return_to: &'a str,
    /// `base64url(sha256(verifier))`.
    pub challenge: &'a str,
    /// The random value echoed back on the redirect.
    pub client_state: &'a str,
}

/// The loopback return address the server accepts for the desktop client.
pub fn valid_handoff_return_to(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port().is_some_and(|port| port >= 1024)
        && url.path() == "/auth-done"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn base64url_text(value: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn check_auth_user(user: AuthUser) -> Result<AuthUser, ApiError> {
    let fields = [&user.id, &user.email, &user.display_name, &user.role];
    if fields
        .iter()
        .any(|field| field.chars().count() > 256 || field.chars().any(char::is_control))
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(user)
}

/// The acting user's Telegram binding: `GET /v1/telegram`. The bot token never
/// appears here; the ids are the user's own.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TelegramStatus {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub linked: bool,
    #[serde(default)]
    pub telegram_user_id: Option<i64>,
    #[serde(default)]
    pub telegram_chat_id: Option<i64>,
    #[serde(default)]
    pub linked_at: Option<String>,
}

impl TelegramStatus {
    /// The linked chat, when the server reports one.
    pub fn chat_label(&self) -> Option<String> {
        self.telegram_chat_id.map(|id| format!("chat {id}"))
    }
}

/// A single-use Telegram linking code from `POST /v1/telegram/link`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TelegramLink {
    pub code: String,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
}

impl TelegramLink {
    /// The exact command the member sends to the bot.
    pub fn command(&self) -> String {
        format!("/start {}", self.code)
    }
}

/// Result of `DELETE /v1/telegram/link`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TelegramUnlink {
    #[serde(default)]
    pub linked: bool,
    #[serde(default)]
    pub was_linked: bool,
}

pub const MEMORY_KINDS: &[&str] = &["preference", "fact", "decision", "context", "note"];
pub const MAX_MEMORY_CONTENT_CHARS: usize = 4_000;
pub const MAX_MEMORY_SOURCE_CHARS: usize = 512;
pub const MAX_CONVERSATION_TITLE_CHARS: usize = 120;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Selection {
    pub provider: String,
    pub model: String,
    /// One of the member's own accounts; `None` means the provider's pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Selection {
    pub fn auto() -> Self {
        Self {
            provider: "auto".into(),
            model: String::new(),
            account: None,
        }
    }

    pub fn is_auto(&self) -> bool {
        self.provider == "auto"
    }
}

#[derive(Debug, Deserialize)]
pub struct Provider {
    pub id: String,
    pub models: Vec<String>,
    // Fail closed if an older server omits approval.
    #[serde(default)]
    pub data_egress_approved: bool,
}

#[derive(Debug, Deserialize)]
pub struct CatalogEntry {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub data_egress_approved: bool,
    /// Friendly name, context window and capability tags, when the provider's
    /// own list gave them.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub context_length: Option<u64>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Thinking levels the model accepts, weakest first; empty when it has
    /// no thinking control.
    #[serde(default)]
    pub thinking: Vec<String>,
    /// The member's usable account ids for this provider, best first.
    #[serde(default)]
    pub account_ids: Vec<String>,
}

/// The open conversation's thinking level and the levels its model accepts.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ThinkingInfo {
    /// The level the owner picked, or `None` for the model's default.
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub levels: Vec<String>,
}

/// A plain label for a thinking level.
pub fn thinking_label(level: &str) -> &'static str {
    match level {
        "off" => "Off",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        _ => "Default",
    }
}

#[derive(Debug, Deserialize)]
pub struct Catalog {
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub entries: Vec<CatalogEntry>,
    pub selection: Selection,
    #[serde(default)]
    pub effective_selection: Option<Selection>,
    #[serde(default)]
    pub thinking: ThinkingInfo,
}

impl Catalog {
    pub fn allows(&self, selection: &Selection) -> bool {
        if selection.is_auto() {
            return self
                .effective_selection
                .as_ref()
                .is_some_and(|effective| self.allows_concrete(effective));
        }
        self.allows_concrete(selection)
    }

    fn allows_concrete(&self, selection: &Selection) -> bool {
        self.providers.iter().any(|p| {
            p.id == selection.provider
                && p.data_egress_approved
                && p.models.contains(&selection.model)
        })
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub version: String,
    #[serde(default)]
    pub audio_enabled: Option<bool>,
    #[serde(default)]
    pub audio_transcription_model: Option<String>,
    #[serde(default)]
    pub audio_understanding_model: Option<String>,
    #[serde(default)]
    pub firecrawl_enabled: Option<bool>,
    #[serde(default)]
    pub telegram_enabled: Option<bool>,
    #[serde(default)]
    pub catalog_fetch: Option<bool>,
    #[serde(default)]
    pub bot_chat_binding: Option<bool>,
    #[serde(default)]
    pub bot_profiles: Option<bool>,
    #[serde(default)]
    pub conversation_titles: Option<bool>,
}

/// Live sandbox posture from `GET /v1/status`.
///
/// Every field is optional on purpose: an older server, or a count the
/// server could not read, must read as "unknown" in the console instead of
/// being invented.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ServerStatus {
    #[serde(default)]
    pub ok: bool,
    /// Pending task count. `-1` means the server could not read it.
    #[serde(default)]
    pub pending_tasks: Option<i64>,
    #[serde(default)]
    pub pending_approvals: Option<i64>,
    #[serde(default)]
    pub approvals: Vec<StatusApproval>,
    #[serde(default)]
    pub policy_version: Option<String>,
}

/// One pending approval as reported by `GET /v1/status`.
#[derive(Clone, Debug, Deserialize)]
pub struct StatusApproval {
    pub id: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub action_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub content: String,
    pub created_at: String,
    /// Bot id on a room or handoff reply. Absent on ordinary assistant text.
    #[serde(default)]
    pub name: Option<String>,
    /// Bot that produced this assistant message, resolved by the server.
    #[serde(default)]
    pub bot: Option<String>,
    /// Files the user attached to this (user) message.
    #[serde(default)]
    pub attachments: Vec<AttachmentInfo>,
    /// True on the reply of a turn that a tool limit ended (0.24): the chat
    /// offers Continue under it.
    #[serde(default)]
    pub limit_reached: bool,
    /// Opaque id of the turn that wrote this message (0.61): a reply shows the
    /// steps and memories of its own turn.
    #[serde(default)]
    pub turn_id: Option<String>,
}

/// One uploaded chat attachment as the server reports it. No server path.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AttachmentInfo {
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub is_image: bool,
}

/// Upload ceiling shown in the picker and enforced before the request.
pub const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
/// Attachments per message.
pub const MAX_ATTACHMENTS: usize = 10;
/// Library upload ceiling (0.74.8): the server artifact-store limit.
pub const MAX_LIBRARY_FILE_BYTES: usize = 100 * 1024 * 1024;
/// Extensions the server accepts for chat attachments.
pub const ATTACHMENT_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "pdf", "docx", "xlsx", "pptx", "txt", "md", "markdown",
    "csv",
];

/// Client-side check mirroring the server allowlist, so a bad pick fails
/// before any bytes are read or sent.
pub fn valid_attachment_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && !trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '"' | '\''))
        && std::path::Path::new(trimmed)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ATTACHMENT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

impl Drop for Message {
    fn drop(&mut self) {
        self.content.zeroize();
        self.id.zeroize();
        self.created_at.zeroize();
        if let Some(name) = self.name.as_mut() {
            name.zeroize();
        }
        if let Some(bot) = self.bot.as_mut() {
            bot.zeroize();
        }
    }
}

/// Rows asked for per transcript page.
const HISTORY_PAGE_ROWS: &str = "100";
const HISTORY_PAGE: usize = 100;

#[derive(Default, Deserialize)]
pub struct History {
    #[serde(deserialize_with = "lenient_messages")]
    pub messages: Vec<Message>,
    /// The conversation's chat cards (0.23), oldest first.
    #[serde(default)]
    pub cards: Vec<ChatCard>,
    /// Older messages exist beyond this page.
    #[serde(default)]
    pub has_more: bool,
    /// The cards read failed: the caller keeps the cards it already has.
    #[serde(skip)]
    pub cards_degraded: bool,
}

/// Read a message list row by row: a row that is not a valid message (an
/// unknown role, a missing field) is dropped, the rest of the transcript
/// still loads.
fn lenient_messages<'de, D>(deserializer: D) -> Result<Vec<Message>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let rows = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(rows
        .into_iter()
        .filter_map(|row| serde_json::from_value::<Message>(row).ok())
        .collect())
}

/// Make a server page safe to show without rejecting the whole transcript:
/// a speaker label that is not a plain bot id is dropped from that row, and a
/// page longer than asked for keeps its newest rows.
pub fn sanitize_history_messages(messages: &mut Vec<Message>) {
    if messages.len() > HISTORY_PAGE {
        messages.drain(..messages.len() - HISTORY_PAGE);
    }
    for message in messages.iter_mut() {
        if message
            .name
            .as_ref()
            .is_some_and(|name| !valid_speaker(name))
        {
            message.name = None;
        }
        if message.bot.as_ref().is_some_and(|bot| !valid_speaker(bot)) {
            message.bot = None;
        }
    }
}

/// One chat card (0.23): a question from a bot, or a request for a secret.
/// Kind, status and payload are checked where they are drawn (`chat_cards`).
/// A secret request never carries a secret value.
#[derive(Clone, Debug, Deserialize)]
pub struct ChatCard {
    pub id: String,
    pub conversation_id: String,
    pub bot: String,
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    pub status: String,
    #[serde(default)]
    pub response: Option<serde_json::Value>,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Deserialize)]
struct CardListing {
    #[serde(default)]
    cards: Vec<ChatCard>,
}

/// One pinned message of a conversation (0.74.39).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PinEntry {
    pub id: String,
    pub role: String,
    #[serde(default)]
    pub content: String,
    pub created_at: String,
}

#[derive(Deserialize)]
struct PinsListing {
    #[serde(default)]
    pins: Vec<PinEntry>,
}

/// One background media job (0.24), as the chat shows it. `kind` is `image`,
/// `video` or `audio`; `status` is `pending`, `done`, `failed` or `expired`.
/// The provider's error text is never shown; `error` is a short local reason.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MediaJob {
    pub id: String,
    pub bot: String,
    pub kind: String,
    pub status: String,
    #[serde(default)]
    pub artifact_hash: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub created_at: String,
}

#[derive(Deserialize)]
struct MediaJobListing {
    #[serde(default)]
    media_jobs: Vec<MediaJob>,
}

/// One pair of per-turn work limits (0.24).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct TurnLimitPair {
    pub max_tool_calls_per_turn: usize,
    pub max_tool_rounds: usize,
}

/// `GET /v1/settings/turn-limits`: what applies now, the config default, the
/// server ceiling, and whether the owner set an override.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct TurnLimitsView {
    pub max_tool_calls_per_turn: usize,
    pub max_tool_rounds: usize,
    pub default: TurnLimitPair,
    pub ceiling: TurnLimitPair,
    #[serde(default)]
    pub overridden: bool,
}

#[derive(Serialize)]
struct TurnLimitsBody {
    max_tool_calls_per_turn: usize,
    max_tool_rounds: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    AwaitingApproval,
    /// Parked until a model route is available again (v0.50).
    WaitingModel,
    /// An effect may already have happened and its outcome is uncertain
    /// (0.74.10): the owner reviews it before anything is retried. Not
    /// terminal — the turn is parked, not finished — and it is never
    /// auto-retried.
    NeedsReview,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Working",
            Self::AwaitingApproval => "Awaiting approval",
            Self::WaitingModel => "Waiting for a model",
            Self::NeedsReview => "Needs review",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Task {
    pub id: String,
    pub kind: String,
    pub bot: String,
    pub status: TaskStatus,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Approval {
    pub id: String,
    pub action_id: String,
    pub tool: String,
    #[serde(default)]
    pub risk_tier: Option<String>,
    pub summary: String,
    pub expires_at: String,
    /// True when this Critical approval must be confirmed with a passkey
    /// (WebAuthn step-up, 0.75.6) instead of a single tap.
    #[serde(default)]
    pub webauthn_required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Once,
    Always,
    Deny,
}

impl ApprovalDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "Approve once",
            Self::Always => "Always allow",
            Self::Deny => "Deny",
        }
    }
}

/// How a room picks the bots that answer. `selected` leaves the choice to the
/// orchestrator; `all` sends every owner message to every team member.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TeamMode {
    Selected,
    All,
}

impl TeamMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selected => "selected",
            Self::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Selected => "Selected",
            Self::All => "All members",
        }
    }
}

/// One member of a room team. `live` is the server's view of the bot.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TeamMember {
    pub bot: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub live: bool,
}

/// The team of a `room:` conversation.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Team {
    pub conversation_id: String,
    pub mode: TeamMode,
    #[serde(default)]
    pub members: Vec<TeamMember>,
    /// Group instructions written by the owner; injected into room turns.
    #[serde(default)]
    pub rules: String,
}

/// One artifact row from `GET /v1/conversations/{id}/library`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LibraryEntry {
    pub action_id: String,
    pub tool: String,
    pub hash: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    /// Media type derived by the server from the file name.
    #[serde(default)]
    pub mime: Option<String>,
    pub created_at: String,
}

/// Transcript of one recorded audio note. The text is model output: untrusted
/// content that the owner reviews before it is sent.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Transcription {
    pub text: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub bytes: usize,
}

#[derive(Deserialize)]
struct TaskEnvelope {
    task: Task,
}
#[derive(Deserialize)]
struct SelectionEnvelope {
    selection: Selection,
}
#[derive(Deserialize)]
struct ApprovalsEnvelope {
    approvals: Vec<Approval>,
}
#[derive(Deserialize)]
struct BotEnvelope {
    bot: CreatedBot,
}
#[derive(Deserialize)]
struct ConversationEnvelope {
    conversation: CreatedConversation,
}
#[derive(Deserialize)]
struct SkillEnvelope {
    skill: CreatedSkill,
}
#[derive(Deserialize)]
struct SkillsEnvelope {
    skills: Vec<SkillSummary>,
}
#[derive(Deserialize)]
struct ConversationSummaryEnvelope {
    conversation: ConversationSummary,
}
#[derive(Deserialize)]
struct MemoriesEnvelope {
    memories: Vec<MemoryEntry>,
}
#[derive(Deserialize)]
struct MemoryEnvelope {
    memory: MemoryEntry,
}
#[derive(Deserialize)]
struct ProvidersEnvelope {
    providers: Vec<ProviderStatus>,
}
#[derive(Deserialize)]
pub(crate) struct ConnectorsEnvelope {
    pub(crate) connectors: Vec<ConnectorStatus>,
}

/// Send one request with the timeout its route deserves. Reads are tried up
/// to three times with short pauses when the connection fails or times out;
/// writes are sent once.
pub(crate) fn send_with_policy(
    method: &Method,
    route: &[&str],
    build: impl Fn() -> reqwest::blocking::RequestBuilder,
) -> Result<reqwest::blocking::Response, ApiError> {
    let timeout = crate::net_policy::request_timeout(method, route);
    let delays: &[Duration] = if crate::net_policy::retries_allowed(method) {
        &crate::net_policy::GET_RETRY_DELAYS
    } else {
        &[]
    };
    crate::net_policy::with_retries(
        delays,
        || {
            build()
                .timeout(timeout)
                .send()
                .map_err(|_| ApiError::Transport)
        },
        ApiError::is_transport,
        std::thread::sleep,
    )
}

/// Build the one HTTP client shape both the authenticated and the public
/// clients use: no retries, cookies, redirects, environment proxies or
/// persistent storage.
fn build_http_client(endpoint: &Url) -> Result<Client, ApiError> {
    // Usage insights (0.67): tells the server this turn came from the desktop.
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "x-serabot-client",
        reqwest::header::HeaderValue::from_static("desktop"),
    );
    let mut builder = Client::builder()
        .default_headers(headers)
        .redirect(Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(crate::net_policy::CONNECT_TIMEOUT)
        .timeout(crate::net_policy::READ_TIMEOUT);
    if endpoint.host_str() == Some("localhost") {
        // Never send a plaintext token to a DNS-resolved non-loopback address.
        builder = builder.resolve("localhost", SocketAddr::from(([127, 0, 0, 1], 0)));
    }
    builder.build().map_err(|_| ApiError::Transport)
}

/// Construct and use only on a worker thread. No retries, cookies, redirects,
/// environment proxies or persistent storage. Errors never retain raw bodies/URLs.
pub struct ApiClient {
    client: Client,
    endpoint: Url,
    token: SecretString,
}

impl ApiClient {
    pub fn new(endpoint: Url, token: SecretString) -> Result<Self, ApiError> {
        validate_endpoint(endpoint.as_str())?;
        if !valid_token(token.expose_secret()) {
            return Err(ApiError::Validation(
                "API token must contain 32–512 visible ASCII characters, without spaces.",
            ));
        }
        let client = build_http_client(&endpoint)?;
        Ok(Self {
            client,
            endpoint,
            token,
        })
    }

    /// True when this client already targets `endpoint` with `token`, so a
    /// caller can keep one client (and its connection pool) across requests.
    pub fn targets(&self, endpoint: &Url, token: &SecretString) -> bool {
        self.endpoint == *endpoint && self.token.expose_secret() == token.expose_secret()
    }

    fn request<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        route: &[&str],
        query: &[(&str, &str)],
        body: Option<&B>,
    ) -> Result<T, ApiError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(route);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let send = || {
            send_with_policy(&method, route, || {
                let mut request = self
                    .client
                    .request(method.clone(), url.clone())
                    .bearer_auth(self.token.expose_secret());
                if let Some(body) = body {
                    request = request.json(body);
                }
                request
            })
        };
        let mut response = send()?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            // The server rejects before running any handler, so asking again is
            // safe for every method. One transient proxy or auth hiccup must
            // not end a session; a real expiry answers 401 twice.
            std::thread::sleep(Duration::from_millis(300));
            response = send()?;
        }
        note_rate_limit(&response);
        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            let mut body = Vec::new();
            let body_read = response.take(MAX_ERROR_BODY).read_to_end(&mut body).is_ok();
            // A 422 names the field that failed. Show that server-authored
            // sentence; any other rejection keeps the generic status text.
            if code == 422
                && let Some(message) = rejection_message(&body)
            {
                return Err(ApiError::Rejected(message));
            }
            // Every other status except the ones with their own fixed wording
            // (401 session, 403/409 policy, 429 retry-after) also shows the
            // server-authored sentence when it is safe — a 502 from an
            // upstream must not read as "SeraBot server unavailable".
            if body_read
                && !matches!(code, 401 | 403 | 409 | 429)
                && let Some((c, message)) = coded_message(&body)
            {
                return Err(ApiError::Coded {
                    status: code,
                    code: c,
                    message,
                });
            }
            return Err(ApiError::Http(code));
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE)
        {
            return Err(ApiError::TooLarge);
        }
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::Transport)?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)
    }

    fn get<T: DeserializeOwned>(
        &self,
        route: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T, ApiError> {
        self.request::<T, ()>(Method::GET, route, query, None)
    }

    pub fn health(&self) -> Result<Health, ApiError> {
        self.get(&["v1", "health"], &[])
    }
    /// `GET /v1/me`: the user the session token belongs to.
    pub fn me(&self) -> Result<AuthUser, ApiError> {
        check_auth_user(self.get(&["v1", "me"], &[])?)
    }
    /// `POST /v1/auth/logout`: end the session on the server. The caller
    /// deletes the stored token afterwards whatever this returns. A `401` means
    /// the server already considers the session over, which is the goal.
    pub fn logout(&self) -> Result<(), ApiError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "auth", "logout"]);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .send()
            .map_err(|_| ApiError::Transport)?;
        match response.status().as_u16() {
            200..=299 | 401 => Ok(()),
            code => Err(ApiError::Http(code)),
        }
    }
    /// The live sandbox posture: pending work, pending approvals and the
    /// policy version the server enforces right now.
    pub fn status(&self) -> Result<ServerStatus, ApiError> {
        self.get(&["v1", "status"], &[])
    }
    pub fn models(&self, conversation: &str) -> Result<Catalog, ApiError> {
        check_id(conversation)?;
        self.get(&["v1", "models"], &[("conversation_id", conversation)])
    }
    /// The newest page of the transcript with the conversation's cards.
    pub fn history(&self, conversation: &str) -> Result<History, ApiError> {
        self.history_page(conversation, None)
    }

    /// One page of rows older than `before` (a message id): "Load earlier".
    /// No cards are read, the first page already carried them.
    pub fn history_before(&self, conversation: &str, before: &str) -> Result<History, ApiError> {
        check_id(before)?;
        self.history_page(conversation, Some(before))
    }

    fn history_page(&self, conversation: &str, before: Option<&str>) -> Result<History, ApiError> {
        check_id(conversation)?;
        let mut query: Vec<(&str, &str)> = vec![("limit", HISTORY_PAGE_ROWS)];
        if let Some(before) = before {
            query.push(("before", before));
        }
        let mut history: History =
            self.get(&["v1", "conversations", conversation, "messages"], &query)?;
        sanitize_history_messages(&mut history.messages);
        if before.is_some() {
            return Ok(history);
        }
        // Cards ride along with the transcript, but they are optional: a
        // failing /cards read must not take the messages down with it.
        match self.list_cards(conversation) {
            Ok(cards) => history.cards = cards,
            Err(_) => history.cards_degraded = true,
        }
        Ok(history)
    }

    /// `GET /v1/conversations/{id}/cards`: the owner's cards, oldest first.
    pub fn list_cards(&self, conversation: &str) -> Result<Vec<ChatCard>, ApiError> {
        check_id(conversation)?;
        let listing: CardListing =
            self.get(&["v1", "conversations", conversation, "cards"], &[])?;
        Ok(listing.cards)
    }

    /// `GET /v1/conversations/{id}/media-jobs`: the owner's background media
    /// jobs in this conversation (0.24), oldest first.
    pub fn media_jobs(&self, conversation: &str) -> Result<Vec<MediaJob>, ApiError> {
        check_id(conversation)?;
        let listing: MediaJobListing =
            self.get(&["v1", "conversations", conversation, "media-jobs"], &[])?;
        Ok(listing.media_jobs)
    }

    /// `GET /v1/logs?level=&q=` (0.28.0): the owner-only log ring buffer,
    /// `{entries:[{ts,level,target,message}]}`. A 404 means the server
    /// predates the route, reported as `Ok(None)` so the Logs tab can say
    /// "not available" instead of failing.
    /// Wave A visibility reads for the Workflows tab (0.29.0). Each leg treats
    /// 404 as unsupported instead of failing the whole bundle.
    pub fn workflows_snapshot(&self) -> Result<crate::workflows::WorkflowsSnapshot, ApiError> {
        let mut snapshot = crate::workflows::WorkflowsSnapshot::default();
        match self.get::<serde_json::Value>(&["v1", "routines"], &[]) {
            Ok(value) => {
                snapshot.routines =
                    crate::workflows::parse_routines(&value).ok_or(ApiError::InvalidResponse)?;
                snapshot.routines_supported = true;
            }
            Err(ApiError::Http(404)) => snapshot.routines_supported = false,
            Err(error) => return Err(error),
        }
        match self.get::<serde_json::Value>(&["v1", "monitoring", "sources"], &[]) {
            Ok(value) => {
                snapshot.sources =
                    crate::workflows::parse_sources(&value).ok_or(ApiError::InvalidResponse)?;
                snapshot.sources_supported = true;
            }
            Err(ApiError::Http(404)) => snapshot.sources_supported = false,
            Err(error) => return Err(error),
        }
        match self.get::<serde_json::Value>(&["v1", "workflows", "active"], &[]) {
            Ok(value) => {
                snapshot.active = crate::workflows::parse_active_workflows(&value)
                    .ok_or(ApiError::InvalidResponse)?;
                snapshot.active_supported = true;
            }
            Err(ApiError::Http(404)) => snapshot.active_supported = false,
            Err(error) => return Err(error),
        }
        Ok(snapshot)
    }

    /// `GET /v1/pipelines` (0.75.4): list the member's routine pipelines.
    pub fn list_pipelines(&self) -> Result<Vec<crate::workflows::PipelineInfo>, ApiError> {
        let value = self.get::<serde_json::Value>(&["v1", "pipelines"], &[])?;
        crate::workflows::parse_pipelines(&value).ok_or(ApiError::InvalidResponse)
    }

    /// `POST /v1/pipelines/{id}/run` (0.75.4): trigger a pipeline run.
    pub fn run_pipeline(
        &self,
        id: &str,
        from_step: Option<usize>,
    ) -> Result<serde_json::Value, ApiError> {
        check_id(id)?;
        let body = match from_step {
            Some(step) => serde_json::json!({ "from_step": step }),
            None => serde_json::json!({}),
        };
        self.request(
            Method::POST,
            &["v1", "pipelines", id, "run"],
            &[],
            Some(&body),
        )
    }

    /// `GET /v1/pipelines/{id}/runs` (0.75.4): list run history for a pipeline.
    pub fn list_pipeline_runs(
        &self,
        id: &str,
    ) -> Result<Vec<crate::workflows::PipelineRunInfo>, ApiError> {
        check_id(id)?;
        let value = self.get::<serde_json::Value>(&["v1", "pipelines", id, "runs"], &[])?;
        crate::workflows::parse_pipeline_runs(&value).ok_or(ApiError::InvalidResponse)
    }

    /// `DELETE /v1/pipelines/{id}` (0.75.4): delete a pipeline.
    pub fn delete_pipeline(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        let _: serde_json::Value =
            self.request(Method::DELETE, &["v1", "pipelines", id], &[], None::<&()>)?;
        Ok(())
    }

    /// `PUT /v1/routines/{name}` (0.30.0 Wave B1).
    pub fn put_routine(
        &self,
        name: &str,
        enabled: Option<bool>,
        time: Option<&str>,
        timezone: Option<&str>,
    ) -> Result<(), ApiError> {
        let _ = self.put_routine_details(name, enabled, time, timezone, None, None)?;
        Ok(())
    }

    /// `PUT /v1/routines/{name}` with optional custom label and prompt (0.45.0).
    pub fn put_routine_details(
        &self,
        name: &str,
        enabled: Option<bool>,
        time: Option<&str>,
        timezone: Option<&str>,
        label: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<serde_json::Value, ApiError> {
        if name.is_empty() || name.len() > 128 {
            return Err(ApiError::Validation("Invalid routine name."));
        }
        if let Some(time) = time
            && !Self::valid_routine_time(time)
        {
            return Err(ApiError::Validation("Time must be HH:MM (24-hour)."));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            enabled: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            time: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            timezone: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            label: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            prompt: Option<&'a str>,
        }
        self.request(
            Method::PUT,
            &["v1", "routines", name],
            &[],
            Some(&Body {
                enabled,
                time,
                timezone,
                label,
                prompt,
            }),
        )
    }

    /// `PUT /v1/workflows/active/{conversation_id}`: update an active multi-step plan (0.45.0).
    pub fn put_active_workflow(
        &self,
        conversation_id: &str,
        goal: Option<&str>,
        items: Option<&[(String, bool)]>,
    ) -> Result<serde_json::Value, ApiError> {
        let conversation_id = conversation_id.trim();
        if conversation_id.is_empty() || conversation_id.len() > 128 {
            return Err(ApiError::Validation("Invalid conversation id."));
        }
        #[derive(Serialize)]
        struct Item<'a> {
            text: &'a str,
            status: &'a str,
        }
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            goal: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            items: Option<Vec<Item<'a>>>,
        }
        let encoded_items = items.map(|list| {
            list.iter()
                .map(|(title, done)| Item {
                    text: title.as_str(),
                    status: if *done { "done" } else { "pending" },
                })
                .collect()
        });
        self.request(
            Method::PUT,
            &["v1", "workflows", "active", conversation_id],
            &[],
            Some(&Body {
                goal,
                items: encoded_items,
            }),
        )
    }

    /// `DELETE /v1/routines/{name}`: remove one routine's schedule (0.34.0).
    pub fn delete_routine(&self, name: &str) -> Result<(), ApiError> {
        if name.is_empty() || name.len() > 128 {
            return Err(ApiError::Validation("Invalid routine name."));
        }
        let _: serde_json::Value =
            self.request(Method::DELETE, &["v1", "routines", name], &[], None::<&()>)?;
        Ok(())
    }

    /// `POST /v1/routines/{name}/run`: run one routine now (0.34.0).
    pub fn run_routine(&self, name: &str) -> Result<String, ApiError> {
        if name.is_empty() || name.len() > 128 {
            return Err(ApiError::Validation("Invalid routine name."));
        }
        #[derive(Deserialize)]
        struct Body {
            task_id: String,
        }
        let body: Body = self.request(
            Method::POST,
            &["v1", "routines", name, "run"],
            &[],
            None::<&()>,
        )?;
        Ok(body.task_id)
    }

    /// `POST /v1/sources/rss`: add one of the caller's own RSS feeds (0.34.0).
    pub fn add_member_feed(&self, name: &str, url: &str) -> Result<(), ApiError> {
        if name.trim().is_empty() || name.chars().count() > 128 {
            return Err(ApiError::Validation(
                "Give the feed a name of 1 to 128 characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            name: &'a str,
            url: &'a str,
        }
        let _: serde_json::Value = self.request(
            Method::POST,
            &["v1", "sources", "rss"],
            &[],
            Some(&Body {
                name: name.trim(),
                url: url.trim(),
            }),
        )?;
        Ok(())
    }

    /// `DELETE /v1/sources/{name}`: remove one of the caller's own feeds (0.34.0).
    pub fn delete_member_feed(&self, name: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.request(Method::DELETE, &["v1", "sources", name], &[], None::<&()>)?;
        Ok(())
    }

    /// `PATCH /v1/sources/{name}` (0.34.0): `enabled` for any source the caller
    /// can see, `url` only for the caller's own feed.
    pub fn patch_source(
        &self,
        name: &str,
        enabled: Option<bool>,
        url: Option<&str>,
    ) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            enabled: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            url: Option<&'a str>,
        }
        let _: serde_json::Value = self.request(
            Method::PATCH,
            &["v1", "sources", name],
            &[],
            Some(&Body { enabled, url }),
        )?;
        Ok(())
    }

    /// `POST /v1/monitoring/run` (0.30.0 Wave B2).
    pub fn run_all_watch_sources(&self) -> Result<String, ApiError> {
        #[derive(Deserialize)]
        struct Body {
            task_id: String,
        }
        let body: Body =
            self.request(Method::POST, &["v1", "monitoring", "run"], &[], None::<&()>)?;
        Ok(body.task_id)
    }

    fn valid_routine_time(value: &str) -> bool {
        let Some((hour, minute)) = value.trim().split_once(':') else {
            return false;
        };
        let Ok(hour) = hour.parse::<u32>() else {
            return false;
        };
        let Ok(minute) = minute.parse::<u32>() else {
            return false;
        };
        hour < 24 && minute < 60
    }

    pub fn logs(
        &self,
        level: Option<&str>,
        query: &str,
    ) -> Result<Option<Vec<crate::logs::LogEntry>>, ApiError> {
        let params = crate::logs::logs_query(level, query);
        match self.get::<serde_json::Value>(&["v1", "logs"], &params) {
            Ok(value) => crate::logs::parse_entries(&value)
                .map(Some)
                .ok_or(ApiError::InvalidResponse),
            Err(ApiError::Http(404)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET /v1/artifacts/{hash}/preview` (0.28.0): the server-rendered
    /// preview `{content_type, text?, image_b64?}`. A 404 (route not shipped
    /// yet, or no preview for this artifact) is `Ok(None)` so the caller
    /// falls back to the download route.
    pub fn artifact_preview(
        &self,
        hash: &str,
    ) -> Result<Option<crate::preview::ArtifactPreview>, ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::Validation("Invalid artifact hash."));
        }
        match self.get::<serde_json::Value>(&["v1", "artifacts", hash, "preview"], &[]) {
            Ok(value) => crate::preview::ArtifactPreview::parse(&value)
                .map(Some)
                .ok_or(ApiError::InvalidResponse),
            Err(ApiError::Http(404)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET /v1/artifacts/{hash}/preview-pdf` (0.74.40): returns real PDF bytes
    /// for PDFs or converted DOCX/PPTX/XLSX artifacts, or `Ok(None)` when the
    /// server cannot convert the file or the route is not available.
    pub fn artifact_preview_pdf(&self, hash: &str) -> Result<Option<Vec<u8>>, ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::Validation("Invalid artifact hash."));
        }
        match self.fetch_file(
            &["v1", "artifacts", hash, "preview-pdf"],
            "preview.pdf",
            25 * 1024 * 1024,
        ) {
            Ok((_, bytes)) if bytes.starts_with(b"%PDF-") => Ok(Some(bytes)),
            Ok(_) => Ok(None),
            Err(ApiError::Http(400 | 404 | 422)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET /v1/settings/turn-limits` (0.24).
    pub fn turn_limits(&self) -> Result<TurnLimitsView, ApiError> {
        self.request(
            Method::GET,
            &["v1", "settings", "turn-limits"],
            &[],
            None::<&()>,
        )
    }

    /// `PUT /v1/settings/turn-limits` (0.24). The server refuses values
    /// outside 1 to its ceiling.
    pub fn set_turn_limits(&self, calls: usize, rounds: usize) -> Result<TurnLimitsView, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "settings", "turn-limits"],
            &[],
            Some(&TurnLimitsBody {
                max_tool_calls_per_turn: calls,
                max_tool_rounds: rounds,
            }),
        )
    }

    /// `DELETE /v1/settings/turn-limits` (0.24): back to the config defaults.
    pub fn reset_turn_limits(&self) -> Result<TurnLimitsView, ApiError> {
        self.request(
            Method::DELETE,
            &["v1", "settings", "turn-limits"],
            &[],
            None::<&()>,
        )
    }

    /// `GET /v1/memory/settings`: Mem0 availability and key status for the
    /// acting user (never the key itself).
    pub fn memory_settings(&self) -> Result<MemorySettingsView, ApiError> {
        self.request(Method::GET, &["v1", "memory", "settings"], &[], None::<&()>)
    }

    /// `PUT /v1/memory/mem0/key` when the server has `memory.provider = "mem0"`.
    pub fn set_mem0_key(&self, api_key: &str) -> Result<(), ApiError> {
        let key = api_key.trim();
        if key.is_empty() {
            return Err(ApiError::Validation("Mem0 API key is empty."));
        }
        #[derive(Deserialize)]
        struct Saved {
            configured: bool,
        }
        let saved: Saved = self.request(
            Method::PUT,
            &["v1", "memory", "mem0", "key"],
            &[],
            Some(&serde_json::json!({ "api_key": key })),
        )?;
        if !saved.configured {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    /// `DELETE /v1/memory/mem0/key`.
    pub fn delete_mem0_key(&self) -> Result<(), ApiError> {
        #[derive(Deserialize)]
        struct Cleared {
            configured: bool,
        }
        let cleared: Cleared = self.request(
            Method::DELETE,
            &["v1", "memory", "mem0", "key"],
            &[],
            None::<&()>,
        )?;
        if cleared.configured {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    /// `PUT /v1/conversations/{id}/thinking`: set the conversation's thinking
    /// level (`None` goes back to the model's default).
    pub fn set_thinking(
        &self,
        conversation: &str,
        level: Option<&str>,
    ) -> Result<Option<String>, ApiError> {
        check_id(conversation)?;
        if level
            .is_some_and(|level| level.len() > 16 || level.chars().any(|c| !c.is_ascii_lowercase()))
        {
            return Err(ApiError::Validation(
                "Choose a thinking level from the list.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            level: Option<&'a str>,
        }
        #[derive(Deserialize)]
        struct Reply {
            thinking: ThinkingInfo,
        }
        let reply: Reply = self.request(
            Method::PUT,
            &["v1", "conversations", conversation, "thinking"],
            &[],
            Some(&Body { level }),
        )?;
        Ok(reply.thinking.level)
    }
    pub fn select(&self, conversation: &str, selection: &Selection) -> Result<Selection, ApiError> {
        check_id(conversation)?;
        if selection.is_auto() {
            // Server stores auto mode; model id is not used.
        } else if selection.provider.is_empty()
            || selection.provider.len() > 128
            || selection.model.is_empty()
            || selection.model.len() > 256
        {
            return Err(ApiError::Validation(
                "Choose a provider and model from the server catalog.",
            ));
        }
        let response: SelectionEnvelope = self.request(
            Method::PUT,
            &["v1", "conversations", conversation, "model"],
            &[],
            Some(selection),
        )?;
        Ok(response.selection)
    }
    /// Local folders: register the allowed roots (id, label, mode; no paths)
    /// and wait up to `wait_secs` for one relayed request. `computer` is sent
    /// only while a computer control session is live: an older server rejects
    /// keys it does not know.
    pub fn local_poll(
        &self,
        roots: &serde_json::Value,
        computer: Option<&crate::computer::PollView>,
        wait_secs: u64,
    ) -> Result<Option<crate::local_folders::LocalRequest>, ApiError> {
        #[derive(Serialize)]
        struct Poll<'a> {
            roots: &'a serde_json::Value,
            wait_secs: u64,
            #[serde(skip_serializing_if = "Option::is_none")]
            computer: Option<&'a crate::computer::PollView>,
        }
        #[derive(Deserialize)]
        struct Reply {
            request: Option<crate::local_folders::LocalRequest>,
        }
        let reply: Reply = self.request(
            Method::POST,
            &["v1", "local", "poll"],
            &[],
            Some(&Poll {
                roots,
                wait_secs: wait_secs.min(25),
                computer,
            }),
        )?;
        if let Some(request) = &reply.request
            && (!valid_id(&request.id) || request.op.len() > 16 || request.root.len() > 64)
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(reply.request)
    }

    /// Answer a relayed local folder request.
    pub fn local_result(&self, id: &str, outcome: Result<String, String>) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::InvalidResponse);
        }
        #[derive(Serialize)]
        struct Answer {
            ok: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            text: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            error: Option<String>,
        }
        let answer = match outcome {
            Ok(text) => Answer {
                ok: true,
                text: Some(text),
                error: None,
            },
            Err(error) => Answer {
                ok: false,
                text: None,
                error: Some(error),
            },
        };
        let _: serde_json::Value = self.request(
            Method::POST,
            &["v1", "local", "result", id],
            &[],
            Some(&answer),
        )?;
        Ok(())
    }

    /// Upload one chat attachment (raw body, `X-Filename`). Returns the
    /// server's record; its id goes into `submit_with`.
    pub fn upload_attachment(
        &self,
        conversation: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<AttachmentInfo, ApiError> {
        check_id(conversation)?;
        if !valid_attachment_name(filename) {
            return Err(ApiError::Validation(
                "Attach an image, PDF, DOCX, XLSX, PPTX, TXT, MD or CSV file.",
            ));
        }
        if bytes.is_empty() {
            return Err(ApiError::Validation("That file is empty."));
        }
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::Validation("Files must be 25 MB or smaller."));
        }
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "conversations", conversation, "attachments"]);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header("X-Filename", filename)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut body = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        if body.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            if matches!(status.as_u16(), 400 | 413 | 422)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
                && let Some(message) = value.get("error").and_then(|value| value.as_str())
                && !message.is_empty()
                && message.len() <= 512
                && !message.chars().any(char::is_control)
            {
                return Err(ApiError::Rejected(message.to_owned()));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        #[derive(Deserialize)]
        struct Envelope {
            attachment: AttachmentInfo,
        }
        let envelope: Envelope =
            serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)?;
        if !valid_id(&envelope.attachment.id) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(envelope.attachment)
    }

    /// Download a file the user attached (own uploads only).
    pub fn attachment_bytes(&self, id: &str) -> Result<(String, Vec<u8>), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Invalid attachment id."));
        }
        self.fetch_file(&["v1", "attachments", id], id, MAX_ARTIFACT_BYTES)
    }

    pub fn submit(&self, conversation: &str, text: &str) -> Result<Task, ApiError> {
        self.submit_with(conversation, text, &[])
    }

    /// Send a message with uploaded attachments. The text may be empty when
    /// at least one attachment is present.
    pub fn submit_with(
        &self,
        conversation: &str,
        text: &str,
        attachments: &[String],
    ) -> Result<Task, ApiError> {
        self.submit_inner(conversation, text, attachments, None)
    }

    /// Send a message that the named bot answers (an `@bot` mention that
    /// routes to a delegate). The server checks the bot against the owner's
    /// own fleet.
    pub fn submit_to(&self, conversation: &str, text: &str, bot: &str) -> Result<Task, ApiError> {
        self.submit_inner(conversation, text, &[], Some(bot))
    }

    fn submit_inner(
        &self,
        conversation: &str,
        text: &str,
        attachments: &[String],
        bot: Option<&str>,
    ) -> Result<Task, ApiError> {
        check_id(conversation)?;
        if attachments.len() > MAX_ATTACHMENTS || !attachments.iter().all(|id| valid_id(id)) {
            return Err(ApiError::Validation("Attach at most 6 files."));
        }
        if bot.is_some_and(|bot| !valid_speaker(bot)) {
            return Err(ApiError::Validation("Choose a bot from the list."));
        }
        let text_ok = valid_text(text) || (!attachments.is_empty() && text.trim().is_empty());
        if !text_ok {
            return Err(ApiError::Validation(
                "Enter 1–8,000 characters of message text.",
            ));
        }
        #[derive(Serialize)]
        struct Submit<'a> {
            conversation_id: &'a str,
            text: &'a str,
            #[serde(skip_serializing_if = "<[String]>::is_empty")]
            attachments: &'a [String],
            #[serde(skip_serializing_if = "Option::is_none")]
            bot: Option<&'a str>,
        }
        let response: TaskEnvelope = self.request(
            Method::POST,
            &["v1", "messages"],
            &[],
            Some(&Submit {
                conversation_id: conversation,
                text,
                attachments,
                bot,
            }),
        )?;
        check_task(response.task)
    }

    /// `GET /v1/handoffs?conversation_id=`: the subagent runs of one chat.
    pub fn list_handoffs(&self, conversation: &str) -> Result<Vec<crate::runs::Handoff>, ApiError> {
        check_id(conversation)?;
        let list: crate::runs::HandoffList =
            self.get(&["v1", "handoffs"], &[("conversation_id", conversation)])?;
        if list.handoffs.len() > crate::runs::MAX_RUNS * 2
            || !list.handoffs.iter().all(|h| valid_id(&h.id))
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(list.handoffs)
    }

    /// `POST /v1/handoffs/{id}/retry`: run a failed subagent again, on its
    /// own chain or on `route`. An unknown effect is never confirmed from
    /// here: the server refuses it and the owner checks the result first.
    pub fn retry_handoff(&self, id: &str, route: Option<&RouteEntry>) -> Result<(), ApiError> {
        check_id(id)?;
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            route_override: Option<&'a RouteEntry>,
        }
        let _: serde_json::Value = self.request(
            Method::POST,
            &["v1", "handoffs", id, "retry"],
            &[],
            Some(&Body {
                route_override: route,
            }),
        )?;
        Ok(())
    }

    /// `POST /v1/handoffs/{id}/cancel`: the per-run Stop.
    pub fn cancel_handoff(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        let _: serde_json::Value = self.request::<serde_json::Value, ()>(
            Method::POST,
            &["v1", "handoffs", id, "cancel"],
            &[],
            None,
        )?;
        Ok(())
    }

    pub fn task(&self, id: &str) -> Result<Task, ApiError> {
        check_id(id)?;
        let response: TaskEnvelope = self.get(&["v1", "tasks", id], &[])?;
        let task = check_task(response.task)?;
        if task.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(task)
    }

    pub fn approvals(&self) -> Result<Vec<Approval>, ApiError> {
        let response: ApprovalsEnvelope = self.get(&["v1", "approvals"], &[])?;
        if response.approvals.len() > 100 {
            return Err(ApiError::InvalidResponse);
        }
        for approval in &response.approvals {
            if !valid_id(&approval.id) || !valid_id(&approval.action_id) {
                return Err(ApiError::InvalidResponse);
            }
            if approval.tool.is_empty()
                || approval.tool.len() > 128
                || approval.summary.chars().count() > 4000
                || approval.expires_at.len() > 64
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.approvals)
    }

    pub fn decide_approval(&self, id: &str, decision: ApprovalDecision) -> Result<(), ApiError> {
        check_id(id)?;
        #[derive(Serialize)]
        struct Body {
            decision: &'static str,
        }
        self.request::<serde_json::Value, Body>(
            Method::POST,
            &["v1", "approvals", id, "decide"],
            &[],
            Some(&Body {
                decision: decision.as_str(),
            }),
        )?;
        Ok(())
    }

    // ------------------------------------------- WebAuthn passkey step-up --
    // (0.75.6) Critical approvals for a member with a registered passkey are
    // confirmed with a WebAuthn assertion instead of a single tap.

    /// Begin passkey registration; returns the creation options JSON.
    pub fn webauthn_register_options(&self) -> Result<serde_json::Value, ApiError> {
        self.request::<serde_json::Value, serde_json::Value>(
            Method::POST,
            &["v1", "webauthn", "register", "options"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    /// Complete passkey registration with the authenticator's response.
    pub fn webauthn_register_verify(
        &self,
        credential: &serde_json::Value,
        name: &str,
    ) -> Result<serde_json::Value, ApiError> {
        self.request::<serde_json::Value, serde_json::Value>(
            Method::POST,
            &["v1", "webauthn", "register", "verify"],
            &[],
            Some(&serde_json::json!({ "credential": credential, "name": name })),
        )
    }

    /// List the acting user's registered passkeys.
    pub fn webauthn_credentials(&self) -> Result<serde_json::Value, ApiError> {
        self.get::<serde_json::Value>(&["v1", "webauthn", "credentials"], &[])
    }

    /// Remove one of the acting user's passkeys by row id.
    pub fn webauthn_delete_credential(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        self.request::<(), ()>(
            Method::DELETE,
            &["v1", "webauthn", "credentials", id],
            &[],
            None,
        )?;
        Ok(())
    }

    /// Begin an assertion ceremony, optionally bound to an approval id.
    pub fn webauthn_assert_options(
        &self,
        approval_id: Option<&str>,
    ) -> Result<serde_json::Value, ApiError> {
        if let Some(id) = approval_id {
            check_id(id)?;
        }
        self.request::<serde_json::Value, serde_json::Value>(
            Method::POST,
            &["v1", "webauthn", "assert", "options"],
            &[],
            Some(&serde_json::json!({ "approval_id": approval_id })),
        )
    }

    /// Confirm a Critical approval with a WebAuthn assertion bound to it.
    pub fn webauthn_confirm_approval(
        &self,
        id: &str,
        credential: &serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        check_id(id)?;
        self.request::<serde_json::Value, serde_json::Value>(
            Method::POST,
            &["v1", "approvals", id, "webauthn-confirm"],
            &[],
            Some(&serde_json::json!({ "credential": credential })),
        )
    }

    pub fn standing_grants(
        &self,
    ) -> Result<crate::standing_grants::StandingGrantsSnapshot, ApiError> {
        let value: serde_json::Value = self.get(&["v1", "standing-grants"], &[])?;
        crate::standing_grants::parse_standing_grants(&value).ok_or(ApiError::InvalidResponse)
    }

    pub fn revoke_standing_grant(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        self.request::<(), ()>(Method::DELETE, &["v1", "standing-grants", id], &[], None)?;
        Ok(())
    }

    pub fn jobs_reliability(
        &self,
    ) -> Result<crate::jobs_reliability::JobsReliabilitySnapshot, ApiError> {
        let value: serde_json::Value = self.get(&["v1", "jobs"], &[])?;
        crate::jobs_reliability::parse_jobs_reliability(&value).ok_or(ApiError::InvalidResponse)
    }

    /// `POST /v1/cards/{id}/answer`: the owner's answer to a question card.
    /// The server posts it into the conversation, which starts a bot turn.
    pub fn answer_card(&self, id: &str, answer: &str) -> Result<(), ApiError> {
        check_id(id)?;
        #[derive(Serialize)]
        struct Body<'a> {
            answer: &'a str,
        }
        self.request::<serde_json::Value, Body>(
            Method::POST,
            &["v1", "cards", id, "answer"],
            &[],
            Some(&Body { answer }),
        )?;
        Ok(())
    }

    /// `POST /v1/cards/{id}/decline`: dismiss a pending card.
    pub fn decline_card(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        self.request::<serde_json::Value, ()>(
            Method::POST,
            &["v1", "cards", id, "decline"],
            &[],
            None,
        )?;
        Ok(())
    }

    /// `POST /v1/cards/{id}/secret`: the value for a secret request. The
    /// server seals it into the owner's vault and replies without it.
    pub fn submit_secret_card(&self, id: &str, value: &str) -> Result<(), ApiError> {
        check_id(id)?;
        #[derive(Serialize)]
        struct Body<'a> {
            value: &'a str,
        }
        self.request::<serde_json::Value, Body>(
            Method::POST,
            &["v1", "cards", id, "secret"],
            &[],
            Some(&Body { value }),
        )?;
        Ok(())
    }

    pub fn create_bot(
        &self,
        id: &str,
        description: &str,
        tools: &[String],
        skills: &[String],
    ) -> Result<CreatedBot, ApiError> {
        if !valid_bot_id(id) {
            return Err(ApiError::Validation(
                "Bot id must be a lowercase slug of at most 32 characters, and cannot be main or a Windows device name.",
            ));
        }
        if !valid_bot_description(description) {
            return Err(ApiError::Validation(
                "Description must be at most 2,000 characters, without control characters.",
            ));
        }
        validate_tool_list(tools)?;
        if skills.len() > MAX_SCAFFOLD_SKILLS {
            return Err(ApiError::Validation("Enter at most 16 skill ids."));
        }
        let mut seen_skills = HashSet::with_capacity(skills.len());
        for skill in skills {
            if !valid_skill_id(skill) {
                return Err(ApiError::Validation(
                    "Skill ids are lowercase slugs such as ask.",
                ));
            }
            if !seen_skills.insert(skill.as_str()) {
                return Err(ApiError::Validation("Each skill id can be listed once."));
            }
        }
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            description: &'a str,
            tools: &'a [String],
            skills: &'a [String],
        }
        let response: BotEnvelope = self.request(
            Method::POST,
            &["v1", "bots"],
            &[],
            Some(&Body {
                id,
                description,
                tools,
                skills,
            }),
        )?;
        check_created_bot(response.bot, id)
    }

    pub fn create_conversation(
        &self,
        kind: ConversationKind,
        slug: &str,
        parent_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<CreatedConversation, ApiError> {
        if !valid_slug(slug) {
            return Err(ApiError::Validation(
                "Slug must be a lowercase slug of at most 32 characters.",
            ));
        }
        let parent_id = parent_id.filter(|parent| !parent.is_empty());
        valid_conversation_parent(kind, parent_id)?;
        let title = title.map(str::trim).filter(|title| !title.is_empty());
        if title.is_some_and(|title| !valid_conversation_title(title)) {
            return Err(ApiError::Validation(
                "Conversation names must be 1–120 visible characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            kind: &'a str,
            slug: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            parent_id: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
        }
        let response: ConversationEnvelope = self.request(
            Method::POST,
            &["v1", "conversations"],
            &[],
            Some(&Body {
                kind: kind.as_str(),
                slug,
                parent_id,
                title,
            }),
        )?;
        check_created_conversation(response.conversation, kind, slug, parent_id)
    }

    pub fn create_skill(
        &self,
        id: &str,
        description: &str,
        body: Option<&str>,
    ) -> Result<CreatedSkill, ApiError> {
        if !valid_new_skill_id(id) {
            return Err(ApiError::Validation(
                "Skill id must be a lowercase slug of at most 64 characters, and cannot be a Windows device name.",
            ));
        }
        let description = description.trim();
        if !valid_skill_description(description) {
            return Err(ApiError::Validation(
                "Description must be one line of at most 500 characters, without quotes or backslashes.",
            ));
        }
        let body = body.map(str::trim).filter(|text| !text.is_empty());
        if let Some(body) = body
            && !valid_skill_body(body)
        {
            return Err(ApiError::Validation(
                "Body must be markdown of at most 96,000 bytes, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            description: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            body: Option<&'a str>,
        }
        let response: SkillEnvelope = self.request(
            Method::POST,
            &["v1", "skills"],
            &[],
            Some(&Body {
                id,
                description,
                body,
            }),
        )?;
        check_created_skill(response.skill, id)
    }

    pub fn list_skills(&self) -> Result<Vec<SkillSummary>, ApiError> {
        let response: SkillsEnvelope = self.get(&["v1", "skills"], &[])?;
        if response.skills.len() > MAX_SKILL_LIST {
            return Err(ApiError::InvalidResponse);
        }
        let mut seen = HashSet::with_capacity(response.skills.len());
        for skill in &response.skills {
            if !valid_skill_id(&skill.id) || !seen.insert(skill.id.as_str()) {
                return Err(ApiError::InvalidResponse);
            }
            if !bounded_skill_label(&skill.name)
                || skill.description.chars().count() > 2_000
                || skill.description.chars().any(|c| c.is_control())
            {
                return Err(ApiError::InvalidResponse);
            }
            if skill
                .pack
                .as_ref()
                .is_some_and(|pack| !valid_skill_id(pack))
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.skills)
    }

    pub fn list_bots(&self) -> Result<Vec<BotSummary>, ApiError> {
        #[derive(Deserialize)]
        struct BotsEnvelope {
            bots: Vec<BotSummary>,
        }
        let response: BotsEnvelope = self.get(&["v1", "bots"], &[])?;
        if response.bots.len() > MAX_BOT_LIST {
            return Err(ApiError::InvalidResponse);
        }
        let mut seen = HashSet::with_capacity(response.bots.len());
        for bot in &response.bots {
            if !valid_speaker(&bot.id) || !seen.insert(bot.id.as_str()) {
                return Err(ApiError::InvalidResponse);
            }
            // Accept future roles; the surface only displays the label.
            if !valid_speaker(&bot.role) {
                return Err(ApiError::InvalidResponse);
            }
            if bot.tools.len() > MAX_BOT_SUMMARY_ITEMS || bot.skills.len() > MAX_BOT_SUMMARY_ITEMS {
                return Err(ApiError::InvalidResponse);
            }
            if bot.require_approval.len() > MAX_BOT_SUMMARY_ITEMS
                || bot.require_approval.iter().any(|tool| {
                    !valid_tool_id(tool) || !bot.tools.iter().any(|listed| listed == tool)
                })
            {
                return Err(ApiError::InvalidResponse);
            }
            if bot.tools.iter().any(|tool| !valid_tool_id(tool))
                || bot.skills.iter().any(|skill| !valid_speaker(skill))
                || bot.packs.len() > 32
                || bot.packs.iter().any(|pack| !valid_pack_id(pack))
            {
                return Err(ApiError::InvalidResponse);
            }
            if bot.display_name.as_deref().is_some_and(|name| {
                name.trim().is_empty()
                    || name.chars().count() > 64
                    || name.chars().any(char::is_control)
            }) || bot.description.as_deref().is_some_and(|text| {
                text.chars().count() > 2_000
                    || text
                        .chars()
                        .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
            }) || bot.avatar.as_deref().is_some_and(|avatar| {
                avatar.chars().count() > 16 || avatar.chars().any(char::is_control)
            }) || bot
                .model
                .as_deref()
                .is_some_and(|model| !valid_model_id(model))
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.bots)
    }

    /// Every shipped template with whether the owner has it: `GET /v1/bots/catalog`.
    pub fn bot_catalog(&self) -> Result<Vec<ShippedBot>, ApiError> {
        #[derive(Deserialize)]
        struct CatalogEnvelope {
            bots: Vec<ShippedBot>,
        }
        let response: CatalogEnvelope = self.get(&["v1", "bots", "catalog"], &[])?;
        if response.bots.len() > MAX_BOT_LIST {
            return Err(ApiError::InvalidResponse);
        }
        let mut seen = HashSet::with_capacity(response.bots.len());
        for bot in &response.bots {
            if !valid_speaker(&bot.id) || !seen.insert(bot.id.as_str()) {
                return Err(ApiError::InvalidResponse);
            }
            if !valid_speaker(&bot.role)
                || bot.title.as_deref().is_some_and(|title| {
                    title.chars().count() > 64 || title.chars().any(char::is_control)
                })
                || bot.description.as_deref().is_some_and(|text| {
                    text.chars().count() > 2_000
                        || text
                            .chars()
                            .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
                })
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.bots)
    }

    /// `POST /v1/bots/catalog/{name}/install`: "Add to my team". A write, so an
    /// unknown outcome is never replayed. A 409 means the owner already has it.
    pub fn install_shipped_bot(&self, name: &str) -> Result<(), ApiError> {
        if !valid_speaker(name) {
            return Err(ApiError::Validation("Bot id is not valid."));
        }
        #[derive(Deserialize)]
        struct InstalledBot {
            id: String,
            installed: bool,
        }
        #[derive(Deserialize)]
        struct InstalledEnvelope {
            bot: InstalledBot,
        }
        let response: InstalledEnvelope = self.request::<_, ()>(
            Method::POST,
            &["v1", "bots", "catalog", name, "install"],
            &[],
            None,
        )?;
        if response.bot.id != name || !response.bot.installed {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    /// Full record of one bot: `GET /v1/bots/{id}`.
    pub fn bot_detail(&self, id: &str) -> Result<BotDetail, ApiError> {
        if !valid_speaker(id) {
            return Err(ApiError::Validation("Bot id is not valid."));
        }
        let detail: BotDetail = self.get(&["v1", "bots", id], &[])?;
        let detail = check_bot_detail(detail)?;
        if detail.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(detail)
    }

    /// Replace tools, skills or approval requirements of one bot:
    /// `PUT /v1/admin/bots/{id}/config`. A write: an unknown outcome is
    /// never replayed.
    pub fn update_bot_config(
        &self,
        id: &str,
        update: &BotConfigUpdate,
    ) -> Result<AdminAck, ApiError> {
        if !valid_speaker(id) {
            return Err(ApiError::Validation("Bot id is not valid."));
        }
        validate_bot_config_update(update)?;
        self.admin_request(Method::PUT, &["v1", "admin", "bots", id, "config"], update)
    }

    /// Token usage report: `GET /v1/usage?days=&bot=&conversation_id=`.
    /// The filters are optional; `days` is the only required parameter.
    pub fn usage(
        &self,
        days: u32,
        bot: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<UsageReport, ApiError> {
        if !(1..=MAX_USAGE_DAYS).contains(&days) {
            return Err(ApiError::Validation("Usage window must be 1–365 days."));
        }
        if bot.is_some_and(|bot| !valid_speaker(bot)) {
            return Err(ApiError::Validation("The bot filter must be a bot id."));
        }
        if conversation_id.is_some_and(|id| !valid_id(id)) {
            return Err(ApiError::Validation("Conversation id is not valid."));
        }
        let days_value = days.to_string();
        let mut query = vec![("days", days_value.as_str())];
        if let Some(bot) = bot {
            query.push(("bot", bot));
        }
        if let Some(conversation_id) = conversation_id {
            query.push(("conversation_id", conversation_id));
        }
        let report: UsageReport = self.get(&["v1", "usage"], &query)?;
        check_usage_report(report)
    }

    /// Server health for the owner: `GET /v1/admin/status` (admin only; a
    /// member gets a 403). Numbers only, bounded in size.
    pub fn server_health(&self) -> Result<ServerHealth, ApiError> {
        let status: ServerHealth = self.get(&["v1", "admin", "status"], &[])?;
        if status.users.len() > 1000 || status.storage.categories.len() > 64 {
            return Err(ApiError::InvalidResponse);
        }
        Ok(status)
    }
    /// One page of conversation metadata. `cursor` is opaque and must come
    /// from a previous `next_cursor`; it is never guessed from UI state.
    pub fn list_conversations(
        &self,
        limit: usize,
        cursor: Option<&str>,
        include_archived: bool,
    ) -> Result<ConversationPage, ApiError> {
        if !(1..=200).contains(&limit) {
            return Err(ApiError::Validation(
                "Conversation page size must be 1–200.",
            ));
        }
        let limit_value = limit.to_string();
        let include_archived = if include_archived { "true" } else { "false" };
        let mut query = vec![
            ("limit", limit_value.as_str()),
            ("include_archived", include_archived),
        ];
        if let Some(cursor) = cursor {
            if !valid_cursor(cursor) {
                return Err(ApiError::Validation("Invalid conversation cursor."));
            }
            query.push(("cursor", cursor));
        }
        let page: ConversationPage = self.get(&["v1", "conversations"], &query)?;
        if page.conversations.len() > limit {
            return Err(ApiError::InvalidResponse);
        }
        for conversation in &page.conversations {
            check_conversation_summary(conversation)?;
        }
        if let Some(next) = &page.next_cursor
            && !valid_cursor(next)
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(page)
    }

    /// `GET /v1/marketplace/plugins`: the catalog with this user's state.
    pub fn marketplace_plugins(&self) -> Result<Vec<crate::marketplace::PluginSummary>, ApiError> {
        let list: crate::marketplace::PluginList =
            self.get(&["v1", "marketplace", "plugins"], &[])?;
        if list.plugins.len() > crate::marketplace::MAX_PLUGINS
            || list
                .plugins
                .iter()
                .any(|plugin| !valid_slug_id(&plugin.slug))
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(list.plugins)
    }

    /// `GET /v1/marketplace/plugins/{slug}`.
    pub fn marketplace_plugin(
        &self,
        slug: &str,
    ) -> Result<crate::marketplace::PluginDetail, ApiError> {
        check_slug(slug)?;
        let detail: crate::marketplace::PluginDetail =
            self.get(&["v1", "marketplace", "plugins", slug], &[])?;
        if detail.plugin.slug != slug
            || detail.plugin.prompts.len() > crate::marketplace::MAX_ITEMS
            || detail.plugin.apps.len() > crate::marketplace::MAX_ITEMS
            || detail.plugin.description.len() > crate::marketplace::MAX_TEXT
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(detail)
    }

    /// Install, enable, disable or uninstall one plugin for this user.
    pub fn marketplace_act(
        &self,
        slug: &str,
        action: crate::marketplace::PluginAction,
    ) -> Result<(), ApiError> {
        use crate::marketplace::PluginAction;
        check_slug(slug)?;
        let leaf = match action {
            PluginAction::Install => "install",
            PluginAction::Enable => "enable",
            PluginAction::Disable => "disable",
            PluginAction::Uninstall => "",
        };
        let _: serde_json::Value = if action == PluginAction::Uninstall {
            self.request::<_, ()>(
                Method::DELETE,
                &["v1", "marketplace", "plugins", slug],
                &[],
                None,
            )?
        } else {
            self.request(
                Method::POST,
                &["v1", "marketplace", "plugins", slug, leaf],
                &[],
                Some(&serde_json::json!({})),
            )?
        };
        Ok(())
    }

    /// `PUT /v1/marketplace/plugins/{slug}/config`. The values go straight to
    /// the server's sealed store; nothing is returned but whether each field
    /// is configured.
    pub fn marketplace_config(
        &self,
        slug: &str,
        values: &[(String, Zeroizing<String>)],
    ) -> Result<(), ApiError> {
        check_slug(slug)?;
        if values.is_empty() || values.len() > crate::marketplace::MAX_ITEMS {
            return Err(ApiError::Validation("Fill in at least one field."));
        }
        let mut map = serde_json::Map::new();
        for (id, value) in values {
            if !valid_id(id) || !crate::marketplace::valid_secret_input(value) {
                return Err(ApiError::Validation("Each field must be one line of text."));
            }
            map.insert(
                id.clone(),
                serde_json::Value::String(value.trim().to_owned()),
            );
        }
        let _: serde_json::Value = self.request(
            Method::PUT,
            &["v1", "marketplace", "plugins", slug, "config"],
            &[],
            Some(&serde_json::json!({ "values": map })),
        )?;
        Ok(())
    }

    /// `POST /v1/marketplace/plugins/{slug}/oauth/start`: the sign-in page, the
    /// state its redirect carries and the loopback address to listen on. The
    /// PKCE verifier stays on the server.
    pub fn marketplace_oauth_start(
        &self,
        slug: &str,
        account_id: &str,
        label: Option<&str>,
    ) -> Result<crate::marketplace::OauthStarted, ApiError> {
        check_slug(slug)?;
        if !crate::marketplace::valid_account_id(account_id) {
            return Err(ApiError::Validation("That account id is not valid."));
        }
        let mut body = serde_json::json!({ "account_id": account_id });
        if let Some(label) = label.map(str::trim).filter(|text| !text.is_empty()) {
            if !crate::marketplace::valid_account_label(label) {
                return Err(ApiError::Validation(
                    "Keep the label to 60 characters on one line.",
                ));
            }
            body["label"] = serde_json::Value::String(label.to_owned());
        }
        let started: crate::marketplace::OauthStarted = self.request(
            Method::POST,
            &["v1", "marketplace", "plugins", slug, "oauth", "start"],
            &[],
            Some(&body),
        )?;
        if !crate::marketplace::check_oauth_started(&started) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(started)
    }

    /// `POST /v1/marketplace/plugins/{slug}/oauth/complete`: hand the code and
    /// state the redirect carried to the server, which swaps them for tokens.
    pub fn marketplace_oauth_complete(
        &self,
        slug: &str,
        code: &str,
        state: &str,
    ) -> Result<crate::marketplace::OauthDone, ApiError> {
        check_slug(slug)?;
        if code.is_empty() || code.len() > 4_096 || code.chars().any(char::is_control) {
            return Err(ApiError::InvalidResponse);
        }
        let done: crate::marketplace::OauthDone = self.request(
            Method::POST,
            &["v1", "marketplace", "plugins", slug, "oauth", "complete"],
            &[],
            Some(&serde_json::json!({ "code": code, "state": state })),
        )?;
        if !crate::marketplace::valid_account_id(&done.account_id) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(done)
    }

    /// `DELETE /v1/marketplace/plugins/{slug}/accounts/{account_id}`: sign out.
    pub fn marketplace_remove_account(&self, slug: &str, account_id: &str) -> Result<(), ApiError> {
        check_slug(slug)?;
        if !crate::marketplace::valid_account_id(account_id) {
            return Err(ApiError::Validation("That account id is not valid."));
        }
        let _: serde_json::Value = self.request::<_, ()>(
            Method::DELETE,
            &["v1", "marketplace", "plugins", slug, "accounts", account_id],
            &[],
            None,
        )?;
        Ok(())
    }

    /// `GET /v1/marketplace/plugins/{slug}/tools`.
    pub fn marketplace_tools(
        &self,
        slug: &str,
    ) -> Result<Vec<crate::marketplace::PluginTool>, ApiError> {
        check_slug(slug)?;
        let list: crate::marketplace::ToolList =
            self.get(&["v1", "marketplace", "plugins", slug, "tools"], &[])?;
        Ok(crate::marketplace::clean_tools(list.tools))
    }

    /// `PUT /v1/marketplace/plugins/{slug}/tools/{tool}`: the owner's switch.
    pub fn marketplace_tool_mode(
        &self,
        slug: &str,
        tool: &str,
        mode: crate::marketplace::ToolMode,
    ) -> Result<(), ApiError> {
        check_slug(slug)?;
        if !crate::marketplace::valid_tool_name(tool) {
            return Err(ApiError::Validation("That tool name is not valid."));
        }
        let _: serde_json::Value = self.request(
            Method::PUT,
            &["v1", "marketplace", "plugins", slug, "tools", tool],
            &[],
            Some(&serde_json::json!({ "mode": mode.word() })),
        )?;
        Ok(())
    }

    /// `GET /v1/whatsapp-link`: the member's linked WhatsApp number.
    /// `GET /v1/relay/net` (0.66): relay settings, providers, live status.
    /// `GET /v1/usage/insights?days=&scope=` (0.67): channels, tunnel, model
    /// latency and failovers, and (admin) the server's 24-hour load.
    pub fn usage_insights(
        &self,
        days: u32,
        everyone: bool,
    ) -> Result<crate::usage_insights::Insights, ApiError> {
        if !(1..=90).contains(&days) {
            return Err(ApiError::Validation("Insights window must be 1–90 days."));
        }
        let days_value = days.to_string();
        let mut query = vec![("days", days_value.as_str())];
        if everyone {
            query.push(("scope", "all"));
        }
        self.get(&["v1", "usage", "insights"], &query)
    }

    /// `GET /v1/budget` (0.75.4): the member's budget status and policy.
    pub fn budget(&self) -> Result<crate::usage_insights::BudgetEnvelope, ApiError> {
        self.get(&["v1", "budget"], &[])
    }

    /// `PUT /v1/budget` (0.75.4): save the member's budget policy.
    pub fn save_budget(
        &self,
        input: &crate::usage_insights::BudgetPolicyInput,
    ) -> Result<crate::usage_insights::BudgetEnvelope, ApiError> {
        self.request(Method::PUT, &["v1", "budget"], &[], Some(input))
    }

    /// `GET /v1/analytics/route-roi?days=N` (0.75.4): cost / cache-hit
    /// leaderboard per bot and per routine.
    pub fn route_roi(&self, days: u32) -> Result<crate::usage_insights::RouteRoiReport, ApiError> {
        if !(1..=365).contains(&days) {
            return Err(ApiError::Validation("ROI window must be 1–365 days."));
        }
        let days_value = days.to_string();
        self.get(
            &["v1", "analytics", "route-roi"],
            &[("days", days_value.as_str())],
        )
    }

    /// `GET /v1/analytics/tool-footprint?days=N` (0.75.4): preloaded pack
    /// overhead and unused tools per bot.
    pub fn tool_footprint(
        &self,
        days: u32,
    ) -> Result<crate::usage_insights::ToolFootprintReport, ApiError> {
        if !(1..=365).contains(&days) {
            return Err(ApiError::Validation("Footprint window must be 1–365 days."));
        }
        let days_value = days.to_string();
        self.get(
            &["v1", "analytics", "tool-footprint"],
            &[("days", days_value.as_str())],
        )
    }

    /// `POST /v1/providers/{id}/canary` (0.75.4): run the synthetic boundary,
    /// schema and prompt-adherence checks against one provider route.
    pub fn provider_canary(
        &self,
        provider_id: &str,
        model: Option<&str>,
    ) -> Result<crate::usage_insights::CanaryReport, ApiError> {
        check_id(provider_id)?;
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            model: Option<&'a str>,
        }
        self.request(
            Method::POST,
            &["v1", "providers", provider_id, "canary"],
            &[],
            Some(&Body { model }),
        )
    }

    /// `GET /v1/bots/health?days=7|30` (0.70): per-bot success rate, turn
    /// times, failing tools and failovers.
    pub fn bot_health(
        &self,
        days: u32,
    ) -> Result<crate::bot_health_view::BotHealthReport, ApiError> {
        let days_value = if days <= 7 { "7" } else { "30" };
        self.get(&["v1", "bots", "health"], &[("days", days_value)])
    }

    pub fn relay_get(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "relay", "net"], &[])
    }

    /// `PUT /v1/relay/net` (0.66): turn the relay on or off, choose providers.
    /// `GET /v1/alerts` (0.68): where the caller's alerts go, and recent ones.
    pub fn alerts_get(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "alerts"], &[])
    }

    /// `PUT /v1/alerts` (0.68).
    pub fn alerts_put(
        &self,
        telegram: bool,
        whatsapp_conversation_id: Option<&str>,
    ) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "alerts"],
            &[],
            Some(&serde_json::json!({
                "telegram": telegram,
                "whatsapp_conversation_id": whatsapp_conversation_id,
            })),
        )
    }

    /// `PUT /v1/alerts` with any of telegram, whatsapp_conversation_id,
    /// auto_send_files, weekly_digest (0.69).
    pub fn alerts_update(&self, body: &serde_json::Value) -> Result<serde_json::Value, ApiError> {
        self.request(Method::PUT, &["v1", "alerts"], &[], Some(body))
    }

    /// `GET /v1/memory/review` (0.70): memories worth a look.
    pub fn memory_review_get(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "memory", "review"], &[])
    }

    /// `POST /v1/memory/review/{id}` (0.70): `keep`, `delete` or
    /// `merge_into:<id>`.
    pub fn memory_review_act(&self, id: &str, action: &str) -> Result<serde_json::Value, ApiError> {
        if !valid_memory_id(id) {
            return Err(ApiError::Validation("Invalid memory id."));
        }
        self.request(
            Method::POST,
            &["v1", "memory", "review", id],
            &[],
            Some(&serde_json::json!({"action": action})),
        )
    }

    /// `POST /v1/brief/preview` (0.70): send me my morning brief now.
    pub fn brief_preview(&self) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "brief", "preview"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    /// `GET /v1/jobs/overview` (0.70): profile, sources, matches, pipeline counts.
    pub fn jobs_overview(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "jobs", "overview"], &[])
    }

    /// `PUT /v1/jobs/sources/{key}` (0.70): switch a source's auto-watch.
    pub fn jobs_source_auto_watch(
        &self,
        key: &str,
        auto_watch: bool,
    ) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "jobs", "sources", key],
            &[],
            Some(&serde_json::json!({"auto_watch": auto_watch})),
        )
    }

    /// `POST /v1/jobs/watch` (0.70): check the job sources now.
    pub fn jobs_watch(&self) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "jobs", "watch"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    /// `POST /v1/alerts/digest` (0.69): send me my weekly digest now.
    pub fn digest_now(&self) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "alerts", "digest"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    /// `GET /v1/usage/costs` (0.69): this month's estimate, budget, prices.
    pub fn costs_get(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "usage", "costs"], &[])
    }

    /// `PUT /v1/usage/budget` (0.69); `None` clears it.
    pub fn budget_put(&self, monthly_usd: Option<f64>) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "usage", "budget"],
            &[],
            Some(&serde_json::json!({"monthly_usd": monthly_usd})),
        )
    }

    /// `PUT /v1/admin/prices` (0.69, owner only): replace the price table.
    pub fn prices_put(&self, prices: &serde_json::Value) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "admin", "prices"],
            &[],
            Some(&serde_json::json!({"prices": prices})),
        )
    }

    /// `GET /v1/admin/prices/suggested` (0.70, owner only): researched,
    /// unverified prices to review before saving.
    pub fn prices_suggested(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "admin", "prices", "suggested"], &[])
    }

    /// `PUT /v1/usage/plans` (0.70): what I pay per month for each plan.
    pub fn plans_put(&self, plans: &serde_json::Value) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "usage", "plans"],
            &[],
            Some(&serde_json::json!({"plans": plans})),
        )
    }

    /// `GET /v1/admin/backups` (0.68, owner only).
    pub fn backups_get(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "admin", "backups"], &[])
    }

    /// `POST /v1/admin/backups/run` (0.68, owner only): back up and test
    /// restore now.
    pub fn backups_run(&self) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "admin", "backups", "run"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    /// `GET /v1/workspace/bundle` (0.75.4): download the signed workspace
    /// bundle ZIP. Returns the server filename and the raw bytes.
    pub fn workspace_bundle_export(&self) -> Result<(String, Vec<u8>), ApiError> {
        self.fetch_file(
            &["v1", "workspace", "bundle"],
            "serabot-workspace.zip",
            MAX_WORKSPACE_BUNDLE_BYTES,
        )
    }

    /// `POST /v1/workspace/import?mode=…` (0.75.4): upload a workspace bundle
    /// ZIP for import. `mode` is "skip", "rename" or "overwrite".
    pub fn workspace_import(
        &self,
        mode: &str,
        bytes: &[u8],
    ) -> Result<serde_json::Value, ApiError> {
        let mode = match mode {
            "rename" | "overwrite" => mode,
            _ => "skip",
        };
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "workspace", "import"]);
        url.query_pairs_mut().append_pair("mode", mode);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header(reqwest::header::CONTENT_TYPE, "application/zip")
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut body = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        if !status.is_success() {
            if matches!(status.as_u16(), 400 | 422)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
                && let Some(message) = value.get("error").and_then(|v| v.as_str())
                && !message.is_empty()
                && message.len() <= 512
            {
                return Err(ApiError::Rejected(message.to_owned()));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)
    }

    /// `GET /v1/workspace/exports` (0.75.4): the caller's export history.
    pub fn workspace_exports(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "workspace", "exports"], &[])
    }

    /// `GET /v1/ops/storage` (0.75.4, owner only): storage health metrics.
    pub fn ops_storage(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "ops", "storage"], &[])
    }

    /// `POST /v1/ops/backup-now` (0.75.4, owner only): trigger a backup now.
    pub fn ops_backup_now(&self) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "ops", "backup-now"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    pub fn relay_put(
        &self,
        enabled: bool,
        providers: &[String],
    ) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "relay", "net"],
            &[],
            Some(&serde_json::json!({"enabled": enabled, "providers": providers})),
        )
    }

    /// `POST /v1/relay/net/exchange` (0.66): hand over frames, get the
    /// waiting ones (the server waits up to 20 s when `wait`).
    pub fn relay_exchange(
        &self,
        frames: &[crate::net_relay::Frame],
        wait: bool,
    ) -> Result<crate::net_relay::Exchange, ApiError> {
        let reply: crate::net_relay::Exchange = self.request(
            Method::POST,
            &["v1", "relay", "net", "exchange"],
            &[],
            Some(&serde_json::json!({"frames": frames, "wait": wait})),
        )?;
        if reply.frames.len() > 4096 {
            return Err(ApiError::InvalidResponse);
        }
        Ok(reply)
    }

    pub fn whatsapp_link_status(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "whatsapp-link"], &[])
    }

    /// `POST /v1/whatsapp-link/pair`: start linking; a QR code (and a pairing
    /// code when a number is given) shows up in the status.
    pub fn whatsapp_link_pair(&self, phone: Option<&str>) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "whatsapp-link", "pair"],
            &[],
            Some(&serde_json::json!({ "phone": phone })),
        )
    }

    /// `PUT /v1/whatsapp-link/allowlist`: the chats that reach the bot.
    pub fn whatsapp_link_allowlist(&self, chats: &[String]) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::PUT,
            &["v1", "whatsapp-link", "allowlist"],
            &[],
            Some(&serde_json::json!({ "chats": chats })),
        )
    }

    /// `DELETE /v1/whatsapp-link`: sign the device out and delete the session.
    pub fn whatsapp_link_sign_out(&self) -> Result<serde_json::Value, ApiError> {
        self.request::<_, ()>(Method::DELETE, &["v1", "whatsapp-link"], &[], None)
    }

    /// `GET /v1/projects`: list the member's project folders with file counts.
    pub fn projects_list(&self) -> Result<serde_json::Value, ApiError> {
        self.get(&["v1", "projects"], &[])
    }

    /// `POST /v1/projects`: create a new project folder.
    pub fn projects_create(&self, name: &str) -> Result<serde_json::Value, ApiError> {
        self.request(
            Method::POST,
            &["v1", "projects"],
            &[],
            Some(&serde_json::json!({ "name": name })),
        )
    }

    /// `GET /v1/projects/{slug}/files`: list files inside one project.
    pub fn projects_files(&self, slug: &str) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        self.get(&["v1", "projects", slug, "files"], &[])
    }

    /// `GET /v1/projects/{slug}/check`: the project's configured check command.
    pub fn projects_check_get(&self, slug: &str) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        self.get(&["v1", "projects", slug, "check"], &[])
    }

    /// `PUT /v1/projects/{slug}/check`: set the check command (argv array).
    pub fn projects_check_put(
        &self,
        slug: &str,
        command: &[String],
    ) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        self.request(
            Method::PUT,
            &["v1", "projects", slug, "check"],
            &[],
            Some(&serde_json::json!({ "command": command })),
        )
    }

    /// `POST /v1/projects/{slug}/check/run`: run the check now.
    pub fn projects_check_run(&self, slug: &str) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        self.request(
            Method::POST,
            &["v1", "projects", slug, "check", "run"],
            &[],
            Some(&serde_json::json!({})),
        )
    }

    /// `GET /v1/projects/{slug}/diagnostics`: latest run plus its diagnostics.
    pub fn projects_diagnostics(&self, slug: &str) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        self.get(&["v1", "projects", slug, "diagnostics"], &[])
    }

    /// `POST /v1/projects/{slug}/upload`: upload a file directly into a project.
    pub fn projects_upload(
        &self,
        slug: &str,
        filename: &str,
        subfolder: Option<&str>,
        bytes: &[u8],
    ) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        if !valid_attachment_name(filename) {
            return Err(ApiError::Validation(
                "Upload an image, PDF, DOCX, XLSX, PPTX, TXT, MD or CSV file.",
            ));
        }
        if bytes.is_empty() {
            return Err(ApiError::Validation("That file is empty."));
        }
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::Validation("Files must be 25 MB or smaller."));
        }
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "projects", slug, "upload"]);
        let mut req = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header("X-Filename", filename)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream");
        if let Some(sub) = subfolder.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("X-Subfolder", sub);
        }
        let response = req
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut body = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        if body.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            if matches!(status.as_u16(), 400 | 413 | 422)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
                && let Some(message) = value.get("error").and_then(|value| value.as_str())
                && !message.is_empty()
                && message.len() <= 512
                && !message.chars().any(char::is_control)
            {
                return Err(ApiError::Rejected(message.to_owned()));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)
    }

    /// `GET /v1/projects/{slug}/files/{*path}`: download one file from a project.
    pub fn projects_download(&self, slug: &str, rel_path: &str) -> Result<Vec<u8>, ApiError> {
        check_id(slug)?;
        let mut url = self.endpoint.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|_| ApiError::InvalidResponse)?;
            segs.clear();
            segs.extend(["v1", "projects", slug, "files"]);
            for part in rel_path.split('/').filter(|p| !p.is_empty()) {
                segs.push(part);
            }
        }
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(ApiError::Http(status.as_u16()));
        }
        let mut out = Vec::new();
        response
            .take(MAX_ATTACHMENT_BYTES as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| ApiError::Transport)?;
        if out.len() > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::TooLarge);
        }
        Ok(out)
    }

    /// `DELETE /v1/projects/{slug}/files/{*path}`: delete a file from a project.
    pub fn projects_delete_file(
        &self,
        slug: &str,
        rel_path: &str,
    ) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        let mut segments = vec!["v1", "projects", slug, "files"];
        let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
        segments.extend(parts);
        self.request::<_, ()>(Method::DELETE, &segments, &[], None)
    }

    /// `PUT /v1/projects/{slug}/files/{*path}`: save a text file from the
    /// workspace editor (0.74).
    pub fn projects_write_file(
        &self,
        slug: &str,
        rel_path: &str,
        content: &str,
    ) -> Result<serde_json::Value, ApiError> {
        check_id(slug)?;
        if content.len() > 1024 * 1024 {
            return Err(ApiError::Validation(
                "Files must be 1 MiB or smaller to edit here.",
            ));
        }
        let mut segments = vec!["v1", "projects", slug, "files"];
        let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
        segments.extend(parts);
        self.request(
            Method::PUT,
            &segments,
            &[],
            Some(&serde_json::json!({ "content": content })),
        )
    }

    /// `GET /v1/connectors/github/native`: the member's GitHub sign-in.
    pub fn github_native(&self) -> Result<crate::marketplace::GithubView, ApiError> {
        self.get(&["v1", "connectors", "github", "native"], &[])
    }

    /// `POST /v1/connectors/github/device/start`: a one-time code to type on
    /// GitHub's own page. The server polls GitHub until it is approved.
    pub fn github_device_start(&self) -> Result<crate::marketplace::GithubDeviceStarted, ApiError> {
        let started: crate::marketplace::GithubDeviceStarted = self.request(
            Method::POST,
            &["v1", "connectors", "github", "device", "start"],
            &[],
            Some(&serde_json::json!({})),
        )?;
        if !crate::marketplace::check_device_started(&started) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(started)
    }

    /// `GET /v1/connectors/github/device/status`.
    pub fn github_device_status(&self) -> Result<crate::marketplace::GithubDeviceStatus, ApiError> {
        let status: crate::marketplace::GithubDeviceStatus =
            self.get(&["v1", "connectors", "github", "device", "status"], &[])?;
        if !matches!(
            status.status.as_str(),
            "pending" | "connected" | "denied" | "expired"
        ) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(status)
    }

    /// `DELETE /v1/connectors/github/native`: forget the sign-in. The reply may
    /// carry GitHub's own page for revoking the app; only a plain https link is kept.
    pub fn github_disconnect(&self) -> Result<Option<String>, ApiError> {
        let done: crate::marketplace::GithubDisconnected = self.request::<_, ()>(
            Method::DELETE,
            &["v1", "connectors", "github", "native"],
            &[],
            None,
        )?;
        Ok(done
            .manage_url
            .filter(|url| crate::marketplace::safe_link(url)))
    }

    /// `GET /v1/mail`: per-user SMTP/IMAP mail connector status (never returns password).
    pub fn mail_status(&self) -> Result<MailStatus, ApiError> {
        self.get(&["v1", "mail"], &[])
    }

    /// `POST /v1/mail/connect`: save per-user SMTP/IMAP credentials and run live SMTP + IMAP login tests.
    /// When `is_update` is true, an empty password is sent through so the server reuses the saved password.
    pub fn mail_connect_with_mode(
        &self,
        req: &MailConnectRequest,
        is_update: bool,
    ) -> Result<MailConnectResponse, ApiError> {
        validate_mail_connect_with_mode(req, is_update)?;
        self.request(Method::POST, &["v1", "mail", "connect"], &[], Some(req))
    }

    /// `POST /v1/mail/connect`: save per-user SMTP/IMAP credentials and run live SMTP + IMAP login tests.
    pub fn mail_connect(&self, req: &MailConnectRequest) -> Result<MailConnectResponse, ApiError> {
        self.mail_connect_with_mode(req, true)
    }

    /// `DELETE /v1/mail`: disconnect and remove saved per-user SMTP/IMAP
    /// credentials. `account` names an extra mailbox (0.74.4); `None`
    /// removes the default one.
    pub fn mail_disconnect(
        &self,
        account: Option<&str>,
    ) -> Result<MailDisconnectResponse, ApiError> {
        let query: &[(&str, &str)] = match account.map(str::trim).filter(|s| !s.is_empty()) {
            Some(label) => &[("account", label)],
            None => &[],
        };
        self.request::<_, ()>(Method::DELETE, &["v1", "mail"], query, None)
    }

    /// `POST /v1/mail/test`: re-run live SMTP + IMAP login tests for a saved mailbox.
    pub fn mail_test(&self, account: Option<&str>) -> Result<MailConnectResponse, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            account: Option<&'a str>,
        }
        let account = account.map(str::trim).filter(|s| !s.is_empty());
        self.request(
            Method::POST,
            &["v1", "mail", "test"],
            &[],
            Some(&Body { account }),
        )
    }

    /// `GET /v1/browser/social/status`: status of the persistent `social` browser profile.
    pub fn browser_social_status(&self) -> Result<SocialBrowserStatus, ApiError> {
        self.get(&["v1", "browser", "social", "status"], &[])
    }

    /// `POST /v1/browser/social/open`: open the persistent `social` browser profile on a platform sign-in page.
    pub fn browser_social_open(&self, platform: &str) -> Result<serde_json::Value, ApiError> {
        let platform = platform.trim();
        if platform.is_empty() {
            return Err(ApiError::Validation("Platform is required."));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            platform: &'a str,
        }
        self.request(
            Method::POST,
            &["v1", "browser", "social", "open"],
            &[],
            Some(&Body { platform }),
        )
    }

    /// `GET /v1/mail/folders?account=`: folder names of one mailbox (0.74.5).
    pub fn mail_folders(&self, account: Option<&str>) -> Result<Vec<String>, ApiError> {
        let query: &[(&str, &str)] = match account.map(str::trim).filter(|s| !s.is_empty()) {
            Some(label) => &[("account", label)],
            None => &[],
        };
        let reply: serde_json::Value = self.get(&["v1", "mail", "folders"], query)?;
        Ok(serde_json::from_value(reply["folders"].clone()).unwrap_or_default())
    }

    /// `GET /v1/mail/messages?account=&folder=&limit=`: newest messages (0.74.5).
    pub fn mail_messages(
        &self,
        account: Option<&str>,
        folder: &str,
        limit: u32,
    ) -> Result<Vec<MailMessageInfo>, ApiError> {
        let mut query: Vec<(&str, String)> =
            vec![("folder", folder.to_owned()), ("limit", limit.to_string())];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label.to_owned()));
        }
        let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let reply: serde_json::Value = self.get(&["v1", "mail", "messages"], &query)?;
        Ok(serde_json::from_value(reply["messages"].clone()).unwrap_or_default())
    }

    /// `GET /v1/mail/messages/{uid}?account=&folder=`: one full message (0.74.5).
    pub fn mail_message(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
    ) -> Result<MailMessageInfo, ApiError> {
        self.mail_message_with_options(account, folder, uid, false)
    }

    /// `GET /v1/mail/messages/{uid}?account=&folder=&allow_remote_images=`: one full message with optional remote image loading (0.74.13).
    pub fn mail_message_with_options(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
        allow_remote_images: bool,
    ) -> Result<MailMessageInfo, ApiError> {
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        if allow_remote_images {
            query.push(("allow_remote_images", "true"));
        }
        let reply: serde_json::Value =
            self.get(&["v1", "mail", "messages", &uid.to_string()], &query)?;
        let inner = reply.get("message").unwrap_or(&reply);
        serde_json::from_value(inner.clone()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `GET /v1/mail/search?account=&folder=&q=&limit=`: search messages in a folder (0.74.12).
    pub fn mail_search(
        &self,
        account: Option<&str>,
        folder: &str,
        query: &str,
        limit: u32,
    ) -> Result<Vec<MailMessage>, ApiError> {
        let mut params: Vec<(&str, String)> = vec![
            ("folder", folder.to_owned()),
            ("q", query.to_owned()),
            ("limit", limit.to_string()),
        ];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("account", label.to_owned()));
        }
        let params: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let reply: serde_json::Value = self.get(&["v1", "mail", "search"], &params)?;
        let arr = reply.get("messages").unwrap_or(&reply);
        serde_json::from_value(arr.clone()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `POST /v1/mail/messages/{uid}/flag`: update `\Seen` / `\Flagged` on a message (0.74.12).
    pub fn mail_flag(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
        seen: Option<bool>,
        flagged: Option<bool>,
    ) -> Result<(), ApiError> {
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        let body = MailFlagRequest {
            folder: folder.to_owned(),
            seen,
            flagged,
        };
        let uid_str = uid.to_string();
        let _: serde_json::Value = self.request(
            Method::POST,
            &["v1", "mail", "messages", &uid_str, "flag"],
            &query,
            Some(&body),
        )?;
        Ok(())
    }

    /// `POST /v1/mail/messages/{uid}/move`: move a message to another folder (0.74.12).
    pub fn mail_move(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
        dest: &str,
    ) -> Result<(), ApiError> {
        let dest = dest.trim();
        if dest.is_empty() {
            return Err(ApiError::Validation("Pick a destination folder."));
        }
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        let body = MailMoveRequest {
            folder: folder.to_owned(),
            dest: dest.to_owned(),
        };
        let uid_str = uid.to_string();
        let _: serde_json::Value = self.request(
            Method::POST,
            &["v1", "mail", "messages", &uid_str, "move"],
            &query,
            Some(&body),
        )?;
        Ok(())
    }

    /// `DELETE /v1/mail/messages/{uid}`: delete a message (0.74.12).
    pub fn mail_delete(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
    ) -> Result<(), ApiError> {
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        let uid_str = uid.to_string();
        let _: serde_json::Value = self.request::<_, ()>(
            Method::DELETE,
            &["v1", "mail", "messages", &uid_str],
            &query,
            None,
        )?;
        Ok(())
    }

    /// `POST /v1/mail/send`: send an email via the connected SMTP account (0.74.12, HTML 0.74.13).
    #[allow(clippy::too_many_arguments)]
    pub fn mail_send(
        &self,
        account: Option<&str>,
        to: &[String],
        cc: &[String],
        bcc: &[String],
        subject: &str,
        body: &str,
        body_html: Option<String>,
        artifact_hashes: &[String],
    ) -> Result<(), ApiError> {
        let recipients: Vec<String> = to
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if recipients.is_empty() {
            return Err(ApiError::Validation("Add at least one recipient."));
        }
        let clean_list = |items: &[String]| -> Vec<String> {
            items
                .iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let req = MailSendRequest {
            account: account
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            to: recipients,
            cc: clean_list(cc),
            bcc: clean_list(bcc),
            subject: subject.to_owned(),
            body: body.to_owned(),
            body_html: body_html.filter(|h| !h.trim().is_empty()),
            artifact_hashes: artifact_hashes
                .iter()
                .map(|h| h.trim().to_owned())
                .filter(|h| !h.is_empty())
                .collect(),
        };
        let _: serde_json::Value =
            self.request(Method::POST, &["v1", "mail", "send"], &[], Some(&req))?;
        Ok(())
    }

    /// `PUT /v1/mail/signature`: update per-account plain/HTML signature and optional logo hash without re-entering credentials (0.74.13).
    pub fn mail_update_signature(
        &self,
        account: Option<&str>,
        signature: Option<String>,
        signature_html: Option<String>,
        signature_logo_hash: Option<String>,
    ) -> Result<(), ApiError> {
        let req = MailUpdateSignatureRequest {
            account: account
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            signature: signature.map(|s| s.trim().to_owned()).unwrap_or_default(),
            signature_html: signature_html.filter(|s| !s.trim().is_empty()),
            signature_logo_hash: signature_logo_hash.filter(|s| !s.trim().is_empty()),
        };
        let _: serde_json::Value =
            self.request(Method::PUT, &["v1", "mail", "signature"], &[], Some(&req))?;
        Ok(())
    }

    /// `PUT /v1/mail/identity`: update sender display name, `From`, and `Reply-To` without re-entering credentials (0.74.42).
    pub fn mail_update_identity(
        &self,
        req: &MailIdentityRequest,
    ) -> Result<MailIdentityResponse, ApiError> {
        self.request(Method::PUT, &["v1", "mail", "identity"], &[], Some(req))
    }

    /// `GET /v1/mail/deliverability?account=`: read-only DNS & configuration deliverability check (0.74.42).
    pub fn mail_deliverability(
        &self,
        account: Option<&str>,
    ) -> Result<MailDeliverabilityReport, ApiError> {
        let query: &[(&str, &str)] = match account.map(str::trim).filter(|s| !s.is_empty()) {
            Some(label) => &[("account", label)],
            None => &[],
        };
        self.get(&["v1", "mail", "deliverability"], query)
    }

    /// `POST /v1/mail/schedule`: schedule an email for future delivery (0.74.13).
    #[allow(clippy::too_many_arguments)]
    pub fn mail_schedule(
        &self,
        account: Option<&str>,
        to: &[String],
        cc: &[String],
        bcc: &[String],
        subject: &str,
        body: &str,
        body_html: Option<String>,
        send_at: i64,
        attachment_hashes: &[String],
    ) -> Result<ScheduledMailItem, ApiError> {
        self.mail_schedule_kind(
            account,
            to,
            cc,
            bcc,
            subject,
            body,
            body_html,
            send_at,
            attachment_hashes,
            None,
        )
    }

    /// `POST /v1/mail/schedule` with `kind = "undo"`: hold a message for a few
    /// seconds so it can still be cancelled with [`ApiClient::mail_cancel_scheduled`]
    /// (0.74.14).
    #[allow(clippy::too_many_arguments)]
    pub fn mail_send_with_undo(
        &self,
        account: Option<&str>,
        to: &[String],
        cc: &[String],
        bcc: &[String],
        subject: &str,
        body: &str,
        body_html: Option<String>,
        send_at: i64,
        attachment_hashes: &[String],
    ) -> Result<ScheduledMailItem, ApiError> {
        self.mail_schedule_kind(
            account,
            to,
            cc,
            bcc,
            subject,
            body,
            body_html,
            send_at,
            attachment_hashes,
            Some("undo"),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn mail_schedule_kind(
        &self,
        account: Option<&str>,
        to: &[String],
        cc: &[String],
        bcc: &[String],
        subject: &str,
        body: &str,
        body_html: Option<String>,
        send_at: i64,
        attachment_hashes: &[String],
        kind: Option<&str>,
    ) -> Result<ScheduledMailItem, ApiError> {
        let recipients: Vec<String> = to
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if recipients.is_empty() {
            return Err(ApiError::Validation("Add at least one recipient."));
        }
        if send_at <= 0 {
            return Err(ApiError::Validation("Pick a valid send time."));
        }
        let clean_list = |items: &[String]| -> Vec<String> {
            items
                .iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let req = MailScheduleRequest {
            account: account
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            to: recipients,
            cc: clean_list(cc),
            bcc: clean_list(bcc),
            subject: subject.to_owned(),
            body: body.to_owned(),
            body_html: body_html.filter(|h| !h.trim().is_empty()),
            send_at,
            kind: kind.map(str::to_owned),
            attachment_hashes: attachment_hashes.to_vec(),
        };
        let reply: serde_json::Value =
            self.request(Method::POST, &["v1", "mail", "schedule"], &[], Some(&req))?;
        let inner = reply
            .get("item")
            .or_else(|| reply.get("scheduled"))
            .unwrap_or(&reply);
        serde_json::from_value(inner.clone()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `GET /v1/mail/scheduled`: list scheduled emails for an account (0.74.13).
    pub fn mail_list_scheduled(
        &self,
        account: Option<&str>,
    ) -> Result<Vec<ScheduledMailItem>, ApiError> {
        let query: &[(&str, &str)] = match account.map(str::trim).filter(|s| !s.is_empty()) {
            Some(label) => &[("account", label)],
            None => &[],
        };
        let reply: serde_json::Value = self.get(&["v1", "mail", "scheduled"], query)?;
        let arr = reply
            .get("items")
            .or_else(|| reply.get("scheduled"))
            .or_else(|| reply.get("messages"))
            .unwrap_or(&reply);
        serde_json::from_value(arr.clone()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `PATCH /v1/mail/scheduled/{id}`: update the send time of a scheduled email (0.74.13).
    pub fn mail_reschedule(&self, id: &str, send_at: i64) -> Result<(), ApiError> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ApiError::Validation("Missing scheduled email ID."));
        }
        if send_at <= 0 {
            return Err(ApiError::Validation("Pick a valid send time."));
        }
        let req = MailRescheduleRequest { send_at };
        let _: serde_json::Value = self.request(
            Method::PATCH,
            &["v1", "mail", "scheduled", id],
            &[],
            Some(&req),
        )?;
        Ok(())
    }

    /// `DELETE /v1/mail/scheduled/{id}`: cancel a pending scheduled email (0.74.13).
    pub fn mail_cancel_scheduled(&self, id: &str) -> Result<(), ApiError> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ApiError::Validation("Missing scheduled email ID."));
        }
        let _: serde_json::Value =
            self.request::<_, ()>(Method::DELETE, &["v1", "mail", "scheduled", id], &[], None)?;
        Ok(())
    }

    /// `POST /v1/mail/scheduled/{id}/send-now`: bump a pending scheduled email
    /// to send immediately (0.74.31).
    pub fn mail_send_now(&self, id: &str) -> Result<(), ApiError> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ApiError::Validation("Missing scheduled email ID."));
        }
        let _: serde_json::Value = self.request::<_, ()>(
            Method::POST,
            &["v1", "mail", "scheduled", id, "send-now"],
            &[],
            None,
        )?;
        Ok(())
    }

    /// `POST /v1/mail/messages/{uid}/snooze`: hide a message until `wake_at` (0.74.14).
    pub fn mail_snooze(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
        wake_at: i64,
        subject: &str,
        from: &str,
    ) -> Result<MailSnoozeItem, ApiError> {
        if wake_at <= 0 {
            return Err(ApiError::Validation("Pick a valid snooze time."));
        }
        let req = MailSnoozeRequest {
            account: account
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            folder: folder.to_owned(),
            wake_at,
            subject: subject.chars().take(300).collect(),
            from: from.chars().take(300).collect(),
        };
        let uid_str = uid.to_string();
        let reply: serde_json::Value = self.request(
            Method::POST,
            &["v1", "mail", "messages", &uid_str, "snooze"],
            &[],
            Some(&req),
        )?;
        let inner = reply.get("item").unwrap_or(&reply);
        serde_json::from_value(inner.clone()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `DELETE /v1/mail/messages/{uid}/snooze`: bring a snoozed message back now (0.74.14).
    pub fn mail_unsnooze(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
    ) -> Result<(), ApiError> {
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        let uid_str = uid.to_string();
        let _: serde_json::Value = self.request::<_, ()>(
            Method::DELETE,
            &["v1", "mail", "messages", &uid_str, "snooze"],
            &query,
            None,
        )?;
        Ok(())
    }

    /// `GET /v1/mail/snoozed`: snoozed messages, soonest first (0.74.14).
    pub fn mail_list_snoozed(
        &self,
        account: Option<&str>,
    ) -> Result<Vec<MailSnoozeItem>, ApiError> {
        let query: &[(&str, &str)] = match account.map(str::trim).filter(|s| !s.is_empty()) {
            Some(label) => &[("account", label)],
            None => &[],
        };
        let reply: serde_json::Value = self.get(&["v1", "mail", "snoozed"], query)?;
        Ok(serde_json::from_value(reply["items"].clone()).unwrap_or_default())
    }

    /// `GET /v1/mail/unread`: unread messages in a folder, without loading any (0.74.15).
    pub fn mail_unread(&self, account: Option<&str>, folder: &str) -> Result<u32, ApiError> {
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        let reply: serde_json::Value = self.get(&["v1", "mail", "unread"], &query)?;
        Ok(reply["unread"]
            .as_u64()
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)))
    }

    /// `GET /v1/mail/contacts?q=`: recipient suggestions, most used first (0.74.14).
    pub fn mail_contacts(&self, q: &str, limit: u32) -> Result<Vec<MailContact>, ApiError> {
        let limit = limit.clamp(1, 20).to_string();
        let query: Vec<(&str, &str)> = vec![("q", q.trim()), ("limit", limit.as_str())];
        let reply: serde_json::Value = self.get(&["v1", "mail", "contacts"], &query)?;
        Ok(serde_json::from_value(reply["items"].clone()).unwrap_or_default())
    }

    /// `GET /v1/mail/saved-searches` (0.74.14).
    pub fn mail_saved_searches(&self) -> Result<Vec<SavedMailSearch>, ApiError> {
        let reply: serde_json::Value = self.get(&["v1", "mail", "saved-searches"], &[])?;
        Ok(serde_json::from_value(reply["items"].clone()).unwrap_or_default())
    }

    /// `POST /v1/mail/saved-searches` (0.74.14).
    pub fn mail_create_saved_search(
        &self,
        name: &str,
        query: &str,
    ) -> Result<SavedMailSearch, ApiError> {
        let name = name.trim();
        let query = query.trim();
        if name.is_empty() || query.is_empty() {
            return Err(ApiError::Validation("Give the search a name and a query."));
        }
        let body = serde_json::json!({ "name": name, "query": query });
        let reply: serde_json::Value = self.request(
            Method::POST,
            &["v1", "mail", "saved-searches"],
            &[],
            Some(&body),
        )?;
        let inner = reply.get("item").unwrap_or(&reply);
        serde_json::from_value(inner.clone()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `DELETE /v1/mail/saved-searches/{id}` (0.74.14).
    pub fn mail_delete_saved_search(&self, id: &str) -> Result<(), ApiError> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ApiError::Validation("Missing saved search ID."));
        }
        let _: serde_json::Value = self.request::<_, ()>(
            Method::DELETE,
            &["v1", "mail", "saved-searches", id],
            &[],
            None,
        )?;
        Ok(())
    }

    /// `POST /v1/mail/drafts`: save or replace a draft in the mailbox's Drafts
    /// folder (0.74.14). Pass the previous `uid` as `replace_uid`.
    pub fn mail_save_draft(&self, req: &MailDraftRequest) -> Result<MailDraftSaved, ApiError> {
        self.request(Method::POST, &["v1", "mail", "drafts"], &[], Some(req))
    }

    /// `POST /v1/mail/unsubscribe`: send the `mailto:` request of a
    /// `List-Unsubscribe` header (0.74.14).
    pub fn mail_unsubscribe(&self, account: Option<&str>, mailto: &str) -> Result<(), ApiError> {
        let mailto = mailto.trim();
        if mailto.is_empty() {
            return Err(ApiError::Validation(
                "This message has no unsubscribe address.",
            ));
        }
        let body = serde_json::json!({
            "account": account.map(str::trim).filter(|s| !s.is_empty()),
            "mailto": mailto,
        });
        let _: serde_json::Value = self.request(
            Method::POST,
            &["v1", "mail", "unsubscribe"],
            &[],
            Some(&body),
        )?;
        Ok(())
    }

    /// `GET /v1/mail/messages/{uid}/attachments/{index}`: download raw attachment bytes (0.74.12).
    pub fn mail_attachment_bytes(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
        index: usize,
    ) -> Result<Vec<u8>, ApiError> {
        let mut url = self.endpoint.clone();
        {
            let uid_str = uid.to_string();
            let idx_str = index.to_string();
            url.path_segments_mut()
                .map_err(|_| ApiError::InvalidResponse)?
                .clear()
                .extend(["v1", "mail", "messages", &uid_str, "attachments", &idx_str]);
        }
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("folder", folder);
            if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("account", label);
            }
        }
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(ApiError::Http(status.as_u16()));
        }
        let mut out = Vec::new();
        response
            .take(MAX_ATTACHMENT_BYTES as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| ApiError::Transport)?;
        if out.len() > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::TooLarge);
        }
        Ok(out)
    }

    /// `POST /v1/mail/messages/{uid}/attachments/{index}/save-to-library`: save one attachment into the member's Library (0.74.12).
    pub fn mail_save_attachment_to_library(
        &self,
        account: Option<&str>,
        folder: &str,
        uid: u32,
        index: usize,
    ) -> Result<serde_json::Value, ApiError> {
        let mut query: Vec<(&str, &str)> = vec![("folder", folder)];
        if let Some(label) = account.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("account", label));
        }
        let uid_str = uid.to_string();
        let idx_str = index.to_string();
        self.request::<_, ()>(
            Method::POST,
            &[
                "v1",
                "mail",
                "messages",
                &uid_str,
                "attachments",
                &idx_str,
                "save-to-library",
            ],
            &query,
            None,
        )
    }

    /// `GET /v1/library`: the member's global Library — bot-made files from
    /// every chat plus the member's uploads, and the OneDrive mirror status
    /// (0.74.8). Distinct from the per-conversation [`Self::library`].
    pub fn global_library(&self) -> Result<LibraryStatus, ApiError> {
        self.get(&["v1", "library"], &[])
    }

    /// `GET /v1/collections`: the member's document collections (0.75.4).
    pub fn list_collections(&self) -> Result<Vec<DocCollection>, ApiError> {
        let reply: CollectionsReply = self.get(&["v1", "collections"], &[])?;
        Ok(reply.collections)
    }

    /// `GET /v1/documents`: the member's indexed RAG documents (0.75.4). Used
    /// to match a Library item (content hash) to its indexed document.
    pub fn list_indexed_documents(&self) -> Result<Vec<IndexedDocument>, ApiError> {
        let reply: IndexedDocumentsReply = self.get(&["v1", "documents"], &[])?;
        Ok(reply.documents)
    }

    /// `GET /v1/collections/{id}/documents`: the documents in one collection.
    pub fn list_collection_documents(
        &self,
        collection_id: &str,
    ) -> Result<Vec<CollectionMember>, ApiError> {
        check_scope_id(collection_id)?;
        let reply: CollectionDocumentsReply =
            self.get(&["v1", "collections", collection_id, "documents"], &[])?;
        Ok(reply.documents)
    }

    /// `GET /v1/collections/{id}/bots/{bot}`: the bot's collection assignments
    /// (0.75.4). The server answers with every assignment of the bot — the
    /// collection id in the path is not used to filter — so one call lists them
    /// all; `collection_id` only has to be a well-formed id.
    pub fn list_bot_collections(
        &self,
        collection_id: &str,
        bot_name: &str,
    ) -> Result<Vec<BotCollectionAssignment>, ApiError> {
        check_scope_id(collection_id)?;
        check_bot_name(bot_name)?;
        let reply: BotCollectionsReply =
            self.get(&["v1", "collections", collection_id, "bots", bot_name], &[])?;
        Ok(reply.assignments)
    }

    /// `PUT /v1/collections/{id}/bots/{bot}` body `{"strict": bool}`: assign a
    /// collection to a bot, or flip its `strict` flag (0.75.4).
    pub fn assign_bot_collection(
        &self,
        collection_id: &str,
        bot_name: &str,
        strict: bool,
    ) -> Result<(), ApiError> {
        check_scope_id(collection_id)?;
        check_bot_name(bot_name)?;
        #[derive(Serialize)]
        struct Body {
            strict: bool,
        }
        let _: serde_json::Value = self.request(
            Method::PUT,
            &["v1", "collections", collection_id, "bots", bot_name],
            &[],
            Some(&Body { strict }),
        )?;
        Ok(())
    }

    /// `POST /v1/collections/{id}/bots/{bot}/remove`: remove a bot's collection
    /// assignment (0.75.4).
    pub fn remove_bot_collection(
        &self,
        collection_id: &str,
        bot_name: &str,
    ) -> Result<(), ApiError> {
        check_scope_id(collection_id)?;
        check_bot_name(bot_name)?;
        let _: serde_json::Value = self.request(
            Method::POST,
            &[
                "v1",
                "collections",
                collection_id,
                "bots",
                bot_name,
                "remove",
            ],
            &[],
            None::<&()>,
        )?;
        Ok(())
    }

    /// `GET /v1/documents/{id}/chunks/{idx}`: one chunk with its preceding and
    /// following context, page number and the document's SHA-256 source hash —
    /// the verification endpoint behind `[cite:<doc_id>:<chunk_idx>]` handles
    /// (0.75.4).
    pub fn get_document_chunk(
        &self,
        document_id: &str,
        chunk_idx: i64,
    ) -> Result<DocumentChunk, ApiError> {
        check_scope_id(document_id)?;
        if chunk_idx < 0 {
            return Err(ApiError::Validation("Invalid chunk index."));
        }
        let idx = chunk_idx.to_string();
        let reply: DocumentChunkReply = self.get(
            &["v1", "documents", document_id, "chunks", idx.as_str()],
            &[],
        )?;
        Ok(reply.chunk)
    }

    /// `POST /v1/library/upload`: one library file (raw body, `X-Filename`).
    /// Any file type up to the 100 MB artifact limit; the server blocklist
    /// still applies to the name.
    pub fn library_upload(
        &self,
        filename: &str,
        bytes: &[u8],
    ) -> Result<LibraryUploadReply, ApiError> {
        let name = filename.trim();
        if name.is_empty()
            || name.len() > 255
            || name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        {
            return Err(ApiError::Validation(
                "Pick a file with a plain name (no path separators).",
            ));
        }
        if bytes.is_empty() {
            return Err(ApiError::Validation("That file is empty."));
        }
        if bytes.len() > MAX_LIBRARY_FILE_BYTES {
            return Err(ApiError::Validation(
                "Library files must be 100 MB or smaller.",
            ));
        }
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "library", "upload"]);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header("X-Filename", name)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut body = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        if body.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            if matches!(status.as_u16(), 400 | 413 | 422)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
                && let Some(message) = value.get("error").and_then(|value| value.as_str())
                && !message.is_empty()
                && message.len() <= 512
                && !message.chars().any(char::is_control)
            {
                return Err(ApiError::Rejected(message.to_owned()));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)
    }

    /// `GET /v1/library/preview-doc?hash=...&kind=pptx|xlsx` (0.74.9):
    /// extracted text of a deck (`{kind, slide_count, slides:[{slide,title,text}], truncated}`)
    /// or a workbook (`{kind, sheet_count, sheets:[{name, rows:[[cell,...]]}], truncated}`).
    /// not shipped yet) is `Ok(None)` so the caller falls back to the
    /// artifact preview endpoint, which already renders slides and sheets.
    pub fn library_preview_doc(
        &self,
        hash: &str,
        kind: &str,
    ) -> Result<Option<LibraryDocPreview>, ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::Validation("Invalid artifact hash."));
        }
        let kind = kind.trim().to_ascii_lowercase();
        if !matches!(kind.as_str(), "pptx" | "xlsx") {
            return Err(ApiError::Validation(
                "Document previews cover pptx and xlsx files.",
            ));
        }
        match self.get::<serde_json::Value>(
            &["v1", "library", "preview-doc"],
            &[("hash", hash), ("kind", kind.as_str())],
        ) {
            Ok(value) => LibraryDocPreview::parse(&value)
                .map(Some)
                .ok_or(ApiError::InvalidResponse),
            Err(ApiError::Http(404)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET /v1/library/thumbnail?hash=...&w=320` (0.74.9): a small
    /// server-rendered thumbnail of an image artifact, as
    /// `(content_type, bytes)`. A 404 (route not shipped yet) is `Ok(None)`
    /// so the caller falls back to the artifact preview endpoint. The bytes
    /// travel over the authenticated client and are rendered as a data URL:
    /// a bare `<img src>` cannot carry the bearer token, so no raw
    /// thumbnail URL is exposed.
    pub fn library_thumbnail(
        &self,
        hash: &str,
        width: u32,
    ) -> Result<Option<(String, Vec<u8>)>, ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::Validation("Invalid artifact hash."));
        }
        let width = width.clamp(64, 1024);
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "library", "thumbnail"]);
        url.query_pairs_mut()
            .append_pair("hash", hash)
            .append_pair("w", &width.to_string());
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.expose_secret())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(ApiError::Http(status.as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_THUMBNAIL_BYTES)
        {
            return Err(ApiError::TooLarge);
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| value.to_ascii_lowercase().starts_with("image/"))
            .map(str::to_owned)
            .ok_or(ApiError::InvalidResponse)?;
        let mut bytes = Vec::new();
        response
            .take(MAX_THUMBNAIL_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::Transport)?;
        if bytes.len() as u64 > MAX_THUMBNAIL_BYTES {
            return Err(ApiError::TooLarge);
        }
        Ok(Some((content_type, bytes)))
    }

    /// `GET /v1/conversations/search?q=...&bot=...&limit=15`: full-text message search.
    /// Gracefully returns an empty hit list when an older server returns 404.
    pub fn search_conversations(
        &self,
        query: &str,
        bot: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ApiError> {
        let q = query.trim();
        if q.chars().count() < 2 || q.chars().count() > 200 {
            return Ok(Vec::new());
        }
        let limit_str = limit.clamp(1, 50).to_string();
        let mut params = vec![("q", q), ("limit", limit_str.as_str())];
        if let Some(bot_id) = bot.map(str::trim).filter(|b| !b.is_empty()) {
            check_id(bot_id)?;
            params.push(("bot", bot_id));
        }
        match self.get::<ConversationSearchResponse>(&["v1", "conversations", "search"], &params) {
            Ok(resp) => Ok(resp.hits),
            Err(ApiError::Http(404)) => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }

    /// `GET /v1/bots/{bot}/chats`: the bot's chats, primary chat first.
    /// `GET /v1/bots/{bot}/library` (0.63): every file in the bot's chats.
    pub fn bot_library(&self, bot: &str) -> Result<crate::bot_library::BotLibrary, ApiError> {
        check_id(bot)?;
        let library: crate::bot_library::BotLibrary =
            self.get(&["v1", "bots", bot, "library"], &[])?;
        if library.items.len() > crate::bot_library::MAX_ITEMS
            || library.items.iter().any(|item| {
                !matches!(item.kind.as_str(), "generated" | "uploaded")
                    || !bounded_text(&item.id, 128)
                    || !bounded_text(&item.created_at, 64)
                    || item
                        .name
                        .as_deref()
                        .is_some_and(|name| !bounded_text(name, 256))
                    || item
                        .filename
                        .as_deref()
                        .is_some_and(|name| !bounded_text(name, 256))
            })
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(library)
    }

    pub fn list_bot_chats(&self, bot: &str) -> Result<crate::bot_chats::BotChatList, ApiError> {
        check_id(bot)?;
        let list: crate::bot_chats::BotChatList = self.get(
            &["v1", "bots", bot, "chats"],
            &[("include_archived", "false")],
        )?;
        if list.chats.len() > crate::bot_chats::MAX_CHATS_PER_BOT
            || !crate::bot_chats::valid_refresh_turns(list.refresh_every_turns)
        {
            return Err(ApiError::InvalidResponse);
        }
        for chat in &list.chats {
            check_bot_chat(chat)?;
        }
        Ok(list)
    }

    /// `POST /v1/bots/{bot}/chats`: start another chat with the bot. It begins
    /// with the bot's memory and a short summary, not the old transcript.
    pub fn create_bot_chat(
        &self,
        bot: &str,
        title: Option<&str>,
    ) -> Result<crate::bot_chats::CreatedBotChat, ApiError> {
        check_id(bot)?;
        let title = title.map(str::trim).filter(|title| !title.is_empty());
        if let Some(title) = title
            && !valid_conversation_title(title)
        {
            return Err(ApiError::Validation(
                "Title must be 1\u{2013}120 characters, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
        }
        let created: crate::bot_chats::CreatedBotChat = self.request(
            Method::POST,
            &["v1", "bots", bot, "chats"],
            &[],
            Some(&Body { title }),
        )?;
        check_bot_chat(&created.chat)?;
        Ok(created)
    }

    /// `PUT /v1/bots/{bot}/chat-settings`: refresh the bot's memory every N
    /// user turns (5 to 500).
    pub fn set_bot_refresh(
        &self,
        bot: &str,
        every: u32,
    ) -> Result<crate::bot_chats::BotChatSettings, ApiError> {
        check_id(bot)?;
        if !crate::bot_chats::valid_refresh_turns(every) {
            return Err(ApiError::Validation(
                "Memory refresh must be between 5 and 500 turns.",
            ));
        }
        #[derive(Serialize)]
        struct Body {
            refresh_every_turns: u32,
        }
        let settings: crate::bot_chats::BotChatSettings = self.request(
            Method::PUT,
            &["v1", "bots", bot, "chat-settings"],
            &[],
            Some(&Body {
                refresh_every_turns: every,
            }),
        )?;
        if settings.refresh_every_turns != every {
            return Err(ApiError::InvalidResponse);
        }
        Ok(settings)
    }

    pub fn rename_conversation(
        &self,
        id: &str,
        title: &str,
    ) -> Result<ConversationSummary, ApiError> {
        check_id(id)?;
        let title = title.trim();
        if !valid_conversation_title(title) {
            return Err(ApiError::Validation(
                "Title must be 1–120 characters, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            title: &'a str,
        }
        let response: ConversationSummaryEnvelope = self.request(
            Method::PATCH,
            &["v1", "conversations", id],
            &[],
            Some(&Body { title }),
        )?;
        check_conversation_summary(&response.conversation)?;
        if response.conversation.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.conversation)
    }

    /// Soft archive. Messages stay on the server.
    pub fn archive_conversation(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        #[derive(Deserialize)]
        struct Body {
            archived: bool,
        }
        let body: Body =
            self.request::<Body, ()>(Method::DELETE, &["v1", "conversations", id], &[], None)?;
        if !body.archived {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    /// Restore an archived conversation to the rail.
    pub fn unarchive_conversation(&self, id: &str) -> Result<(), ApiError> {
        check_id(id)?;
        #[derive(Deserialize)]
        struct Body {
            archived: bool,
        }
        let body: Body = self.request::<Body, ()>(
            Method::POST,
            &["v1", "conversations", id, "unarchive"],
            &[],
            None,
        )?;
        if body.archived {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    /// List the owner's memories. `origin` is `all`, `explicit` or
    /// `extracted`; `status` is `active`, `superseded` or `all`. Search text
    /// is a lexical match over every memory that passes the filters.
    pub fn list_memories(
        &self,
        query: Option<&str>,
        origin: &str,
        status: &str,
    ) -> Result<Vec<MemoryEntry>, ApiError> {
        let mut params = vec![("limit", "200"), ("origin", origin), ("status", status)];
        if let Some(query) = query.map(str::trim).filter(|query| !query.is_empty()) {
            if query.chars().count() > 200 || query.chars().any(|c| c.is_control()) {
                return Err(ApiError::Validation(
                    "Search text must be at most 200 characters.",
                ));
            }
            params.push(("q", query));
        }
        let response: MemoriesEnvelope = self.get(&["v1", "memories"], &params)?;
        if response.memories.len() > 200 {
            return Err(ApiError::InvalidResponse);
        }
        let mut seen = HashSet::with_capacity(response.memories.len());
        for memory in &response.memories {
            check_memory(memory)?;
            if !seen.insert(memory.id.as_str()) {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.memories)
    }

    pub fn add_memory(
        &self,
        kind: &str,
        content: &str,
        source: &str,
    ) -> Result<MemoryEntry, ApiError> {
        if !valid_memory_kind(kind) {
            return Err(ApiError::Validation(
                "Choose a memory kind: preference, fact, decision, context or note.",
            ));
        }
        if !valid_memory_content(content) {
            return Err(ApiError::Validation(
                "Memory must be 1–4,000 characters, without control characters.",
            ));
        }
        let source = source.trim();
        if !valid_memory_source(source) {
            return Err(ApiError::Validation(
                "Source must be at most 512 characters, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            kind: &'a str,
            content: &'a str,
            source: &'a str,
        }
        let response: MemoryEnvelope = self.request(
            Method::POST,
            &["v1", "memories"],
            &[],
            Some(&Body {
                kind,
                content,
                source,
            }),
        )?;
        check_memory(&response.memory)?;
        if response.memory.kind != kind {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.memory)
    }

    /// Replace the wording of one memory. Only the content changes here.
    pub fn update_memory(&self, id: &str, content: &str) -> Result<MemoryEntry, ApiError> {
        if !valid_memory_id(id) {
            return Err(ApiError::Validation("Invalid memory id."));
        }
        if !valid_memory_content(content) {
            return Err(ApiError::Validation(
                "Memory must be 1–4,000 characters, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            content: &'a str,
        }
        let response: MemoryEnvelope = self.request(
            Method::PATCH,
            &["v1", "memories", id],
            &[],
            Some(&Body { content }),
        )?;
        check_memory(&response.memory)?;
        if response.memory.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.memory)
    }

    /// Approve (`active`) or archive (`superseded`) a held memory.
    pub fn set_memory_status(&self, id: &str, status: &str) -> Result<MemoryEntry, ApiError> {
        if !valid_memory_id(id) {
            return Err(ApiError::Validation("Invalid memory id."));
        }
        if !matches!(status, "active" | "superseded") {
            return Err(ApiError::Validation("Invalid memory status."));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            status: &'a str,
        }
        let response: MemoryEnvelope = self.request(
            Method::PATCH,
            &["v1", "memories", id],
            &[],
            Some(&Body { status }),
        )?;
        check_memory(&response.memory)?;
        if response.memory.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.memory)
    }

    pub fn memory_stats(&self) -> Result<MemoryStatsView, ApiError> {
        #[derive(Deserialize)]
        struct Envelope {
            stats: MemoryStatsView,
        }
        let response: Envelope = self.get(&["v1", "memories", "stats"], &[])?;
        Ok(response.stats)
    }

    pub fn delete_memory(&self, id: &str) -> Result<(), ApiError> {
        if !valid_memory_id(id) {
            return Err(ApiError::Validation("Invalid memory id."));
        }
        #[derive(Deserialize)]
        struct Body {
            deleted: String,
        }
        let body: Body =
            self.request::<Body, ()>(Method::DELETE, &["v1", "memories", id], &[], None)?;
        if body.deleted != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    // --- Tasks tab (0.25.0) ---

    /// List the account's personal tasks, optionally filtered by status and a
    /// due range (the calendar view passes `from`/`to`).
    pub fn list_tasks(
        &self,
        status: Option<&str>,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Vec<TaskEntry>, ApiError> {
        let mut params: Vec<(&str, &str)> = vec![("limit", "500")];
        if let Some(status) = status {
            params.push(("status", status));
        }
        if let Some(from) = from {
            params.push(("from", from));
        }
        if let Some(to) = to {
            params.push(("to", to));
        }
        #[derive(Deserialize)]
        struct Envelope {
            tasks: Vec<TaskEntry>,
        }
        let response: Envelope = self.get(&["v1", "tasks"], &params)?;
        if response.tasks.len() > 500 {
            return Err(ApiError::InvalidResponse);
        }
        let mut seen = HashSet::with_capacity(response.tasks.len());
        for task in &response.tasks {
            if !valid_task_id(&task.id) || !seen.insert(task.id.as_str()) {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.tasks)
    }

    pub fn create_task(&self, title: &str, due: Option<&str>) -> Result<TaskEntry, ApiError> {
        if title.trim().is_empty()
            || title.chars().count() > 200
            || title.chars().any(char::is_control)
        {
            return Err(ApiError::Validation(
                "Task title must be 1–200 characters, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            title: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            due: Option<&'a str>,
        }
        #[derive(Deserialize)]
        struct Envelope {
            task: TaskEntry,
        }
        let response: Envelope = self.request(
            Method::POST,
            &["v1", "tasks"],
            &[],
            Some(&Body {
                title,
                due: due.map(str::trim).filter(|value| !value.is_empty()),
            }),
        )?;
        if !valid_task_id(&response.task.id) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.task)
    }

    pub fn patch_task_status(&self, id: &str, status: &str) -> Result<TaskEntry, ApiError> {
        self.update_task(
            id,
            &TaskUpdate {
                status: Some(status.to_owned()),
                ..Default::default()
            },
        )
    }

    pub fn update_task(&self, id: &str, update: &TaskUpdate) -> Result<TaskEntry, ApiError> {
        if !valid_task_id(id) {
            return Err(ApiError::Validation("Invalid task id."));
        }
        let title = match update.title.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(ApiError::Validation("Title cannot be empty."));
                }
                Some(trimmed)
            }
            None => None,
        };
        if let Some(status) = update.status.as_deref()
            && !matches!(status, "todo" | "doing" | "done")
        {
            return Err(ApiError::Validation("Status must be todo, doing or done."));
        }
        let due = update.due.as_ref().map(|inner| {
            inner
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        });
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            notes: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            status: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            due: Option<Option<&'a str>>,
        }
        #[derive(Deserialize)]
        struct Envelope {
            task: TaskEntry,
        }
        let response: Envelope = self.request(
            Method::PATCH,
            &["v1", "tasks", id],
            &[],
            Some(&Body {
                title,
                notes: update.notes.as_deref(),
                status: update.status.as_deref(),
                due,
            }),
        )?;
        if response.task.id != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.task)
    }

    pub fn delete_task(&self, id: &str) -> Result<(), ApiError> {
        if !valid_task_id(id) {
            return Err(ApiError::Validation("Invalid task id."));
        }
        #[derive(Deserialize)]
        struct Body {
            deleted: String,
        }
        let body: Body =
            self.request::<Body, ()>(Method::DELETE, &["v1", "tasks", id], &[], None)?;
        if body.deleted != id {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    pub fn task_prefs(&self) -> Result<TaskPrefs, ApiError> {
        #[derive(Deserialize)]
        struct Envelope {
            prefs: TaskPrefs,
        }
        let response: Envelope = self.get(&["v1", "tasks", "prefs"], &[])?;
        if !valid_sync_provider(&response.prefs.sync_provider) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.prefs)
    }

    pub fn put_task_prefs(&self, sync_provider: &str) -> Result<TaskPrefs, ApiError> {
        if !valid_sync_provider(sync_provider) {
            return Err(ApiError::Validation("Unknown sync provider."));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            sync_provider: &'a str,
        }
        #[derive(Deserialize)]
        struct Envelope {
            prefs: TaskPrefs,
        }
        let response: Envelope = self.request(
            Method::PUT,
            &["v1", "tasks", "prefs"],
            &[],
            Some(&Body { sync_provider }),
        )?;
        Ok(response.prefs)
    }

    pub fn task_sync_status(&self) -> Result<TaskSyncStatus, ApiError> {
        #[derive(Deserialize)]
        struct Envelope {
            prefs: TaskPrefs,
            signed_in: BTreeMap<String, bool>,
        }
        let response: Envelope = self.get(&["v1", "tasks", "sync", "status"], &[])?;
        Ok(TaskSyncStatus {
            prefs: response.prefs,
            signed_in: response.signed_in,
        })
    }

    fn task_sync_run_payload() -> serde_json::Value {
        serde_json::json!({})
    }

    /// Run one sync pass for the stored (or given) provider.
    pub fn run_task_sync(&self) -> Result<TaskSyncReport, ApiError> {
        #[derive(Deserialize)]
        struct Envelope {
            provider: String,
            report: SyncReport,
        }
        let body = Self::task_sync_run_payload();
        let response: Envelope = self.request(
            Method::POST,
            &["v1", "tasks", "sync", "run"],
            &[],
            Some(&body),
        )?;
        Ok(TaskSyncReport {
            provider: response.provider,
            report: response.report,
        })
    }

    /// Read-only calendar events in `[from, to]` from the chosen provider.
    pub fn task_calendar_events(
        &self,
        from: &str,
        to: &str,
    ) -> Result<TaskCalendarResult, ApiError> {
        #[derive(Deserialize)]
        struct Envelope {
            events: Vec<TaskEvent>,
            #[serde(default)]
            provider_warnings: Vec<TaskCalendarWarning>,
        }
        let response: Envelope =
            self.get(&["v1", "tasks", "calendar"], &[("from", from), ("to", to)])?;
        if response.events.len() > 250 {
            return Err(ApiError::InvalidResponse);
        }
        Ok(TaskCalendarResult {
            events: response.events,
            warnings: response.provider_warnings,
        })
    }

    /// Begin the per-user Google/Microsoft sign-in for task sync (PKCE). The
    /// console owns the browser leg and the loopback listener.
    pub fn task_sync_oauth_start(
        &self,
        provider: &str,
        redirect_uri: &str,
        challenge: &str,
        state: &str,
    ) -> Result<String, ApiError> {
        if !matches!(provider, "tasks_google" | "tasks_microsoft") {
            return Err(ApiError::Validation(
                "provider must be tasks_google or tasks_microsoft.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            provider: &'a str,
            redirect_uri: &'a str,
            challenge: &'a str,
            state: &'a str,
        }
        #[derive(Deserialize)]
        struct Envelope {
            url: String,
        }
        let response: Envelope = self.request(
            Method::POST,
            &["v1", "tasks", "sync", "oauth", "start"],
            &[],
            Some(&Body {
                provider,
                redirect_uri,
                challenge,
                state,
            }),
        )?;
        Ok(response.url)
    }

    pub fn task_sync_oauth_complete(
        &self,
        provider: &str,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            provider: &'a str,
            code: &'a str,
            verifier: &'a str,
            redirect_uri: &'a str,
        }
        #[derive(Deserialize)]
        struct Envelope {
            signed_in: bool,
        }
        let response: Envelope = self.request(
            Method::POST,
            &["v1", "tasks", "sync", "oauth", "complete"],
            &[],
            Some(&Body {
                provider,
                code,
                verifier,
                redirect_uri,
            }),
        )?;
        if !response.signed_in {
            return Err(ApiError::InvalidResponse);
        }
        Ok(())
    }

    pub fn task_sync_oauth_disconnect(&self, provider: &str) -> Result<(), ApiError> {
        self.request::<serde_json::Value, ()>(
            Method::DELETE,
            &["v1", "tasks", "sync", "oauth", provider],
            &[],
            None,
        )?;
        Ok(())
    }

    pub fn providers(&self) -> Result<Vec<ProviderStatus>, ApiError> {
        let response: ProvidersEnvelope = self.get(&["v1", "providers"], &[])?;
        if response.providers.len() > 64 {
            return Err(ApiError::InvalidResponse);
        }
        let mut seen = HashSet::with_capacity(response.providers.len());
        for provider in &response.providers {
            if !bounded_text(&provider.id, 128)
                || !bounded_text(&provider.kind, 64)
                || !seen.insert(provider.id.as_str())
                || provider.models.len() > 256
                || provider
                    .models
                    .iter()
                    .any(|model| !bounded_text(model, 256))
                || provider.routing_classes.len() > 32
                || provider
                    .routing_classes
                    .iter()
                    .any(|class| !bounded_text(class, 64))
                || !valid_secret_map(&provider.secrets)
                || !valid_accounts(&provider.accounts)
                || provider.signin.len() > 4
                || provider.signin.iter().any(|flow| !bounded_text(flow, 16))
                || provider
                    .signin_risk
                    .as_deref()
                    .is_some_and(|risk| !bounded_text(risk, 512))
                || provider
                    .plan_signin
                    .as_deref()
                    .is_some_and(|word| !bounded_text(word, 32))
                || provider
                    .signin_setup
                    .as_deref()
                    .is_some_and(|word| !bounded_text(word, 32))
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.providers)
    }

    /// The acting user's Telegram binding: `GET /v1/telegram`.
    pub fn telegram(&self) -> Result<TelegramStatus, ApiError> {
        let status: TelegramStatus = self.get(&["v1", "telegram"], &[])?;
        check_telegram_status(status)
    }

    /// Mint a single-use linking code: `POST /v1/telegram/link`.
    pub fn telegram_link(&self) -> Result<TelegramLink, ApiError> {
        let link: TelegramLink =
            self.request::<TelegramLink, ()>(Method::POST, &["v1", "telegram", "link"], &[], None)?;
        check_telegram_link(link)
    }

    /// Unlink the acting user's chat: `DELETE /v1/telegram/link`. Returns
    /// whether a binding was actually removed.
    pub fn telegram_unlink(&self) -> Result<bool, ApiError> {
        let response: TelegramUnlink = self.request::<TelegramUnlink, ()>(
            Method::DELETE,
            &["v1", "telegram", "link"],
            &[],
            None,
        )?;
        if response.linked {
            return Err(ApiError::InvalidResponse);
        }
        Ok(response.was_linked)
    }

    pub fn connectors(&self) -> Result<Vec<ConnectorStatus>, ApiError> {
        let response: ConnectorsEnvelope = self.get(&["v1", "connectors"], &[])?;
        Self::normalize_and_validate_connectors(response)
    }

    pub(crate) fn normalize_and_validate_connectors(
        mut response: ConnectorsEnvelope,
    ) -> Result<Vec<ConnectorStatus>, ApiError> {
        if response.connectors.len() > 64 {
            return Err(ApiError::InvalidResponse);
        }
        for connector in &mut response.connectors {
            if connector
                .redirect_uri
                .as_deref()
                .is_some_and(|s| s.trim().is_empty())
            {
                connector.redirect_uri = None;
            }
            if connector
                .api_base
                .as_deref()
                .is_some_and(|s| s.trim().is_empty())
            {
                connector.api_base = None;
            }
            if connector
                .default_inbox_id
                .as_deref()
                .is_some_and(|s| s.trim().is_empty())
            {
                connector.default_inbox_id = None;
            }
        }
        let mut seen = HashSet::with_capacity(response.connectors.len());
        for connector in &response.connectors {
            if !bounded_text(&connector.id, 128)
                || !bounded_text(&connector.kind, 32)
                || !seen.insert(connector.id.as_str())
                || connector
                    .redirect_uri
                    .as_deref()
                    .is_some_and(|uri| !bounded_text(uri, 2_048))
                || connector
                    .api_base
                    .as_deref()
                    .is_some_and(|base| !bounded_text(base, 2_048))
                || connector
                    .default_inbox_id
                    .as_deref()
                    .is_some_and(|inbox| !bounded_text(inbox, 256))
                || !valid_secret_map(&connector.secrets)
                || connector.personal.as_ref().is_some_and(|personal| {
                    !matches!(
                        personal.state.as_str(),
                        "not_set_up" | "ready" | "connected"
                    ) || personal
                        .account
                        .as_deref()
                        .is_some_and(|account| !bounded_text(account, 256))
                        || personal
                            .hint
                            .as_deref()
                            .is_some_and(|hint| !bounded_text(hint, 512))
                        || personal
                            .redirect_uri
                            .as_deref()
                            .is_some_and(|uri| !bounded_text(uri, 2_048))
                        || personal.methods.len() > 4
                        || personal
                            .methods
                            .iter()
                            .any(|method| !matches!(method.as_str(), "oauth" | "token"))
                })
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.connectors)
    }

    /// Read the team of a room conversation.
    pub fn get_team(&self, conversation: &str) -> Result<Team, ApiError> {
        check_id(conversation)?;
        check_room(conversation)?;
        self.get(&["v1", "conversations", conversation, "team"], &[])
    }

    /// Replace the team of a room conversation. The call is a write: when the
    /// outcome is unknown it must never be replayed.
    pub fn set_team(
        &self,
        conversation: &str,
        members: &[String],
        mode: TeamMode,
        rules: &str,
    ) -> Result<Team, ApiError> {
        check_id(conversation)?;
        check_room(conversation)?;
        validate_team_members(members)?;
        if rules.chars().count() > 4_000
            || rules
                .chars()
                .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
        {
            return Err(ApiError::Validation(
                "Group instructions must be at most 4,000 characters, without control characters.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            members: &'a [String],
            mode: TeamMode,
            rules: &'a str,
        }
        self.request(
            Method::PUT,
            &["v1", "conversations", conversation, "team"],
            &[],
            Some(&Body {
                members,
                mode,
                rules,
            }),
        )
    }

    /// The artifact library of any conversation: files the gateway produced
    /// inside its turns, newest first.
    pub fn library(&self, conversation: &str) -> Result<Vec<LibraryEntry>, ApiError> {
        check_id(conversation)?;
        #[derive(Deserialize)]
        struct Envelope {
            artifacts: Vec<LibraryEntry>,
        }
        let response: Envelope =
            self.get(&["v1", "conversations", conversation, "library"], &[])?;
        if response.artifacts.len() > 100 {
            return Err(ApiError::InvalidResponse);
        }
        for entry in &response.artifacts {
            let hash_ok =
                entry.hash.len() == 64 && entry.hash.bytes().all(|byte| byte.is_ascii_hexdigit());
            if !hash_ok
                || !bounded_text(&entry.tool, 128)
                || !bounded_text(&entry.created_at, 64)
                || entry
                    .filename
                    .as_deref()
                    .is_some_and(|name| !bounded_text(name, 256))
                || entry
                    .title
                    .as_deref()
                    .is_some_and(|title| !bounded_text(title, 256))
                || !valid_id(&entry.action_id)
            {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(response.artifacts)
    }

    /// The goal and todo list of one conversation, plus its auto-approve
    /// switch. An older server without these routes yields no plan and off.
    pub fn chat_state(
        &self,
        conversation: &str,
    ) -> Result<(Option<crate::chat_plan::ChatPlan>, bool), ApiError> {
        check_id(conversation)?;
        let plan: Result<serde_json::Value, ApiError> =
            self.get(&["v1", "conversations", conversation, "plan"], &[]);
        let plan = match plan {
            Ok(body) => body
                .get("plan")
                .and_then(crate::chat_plan::ChatPlan::from_value),
            Err(ApiError::Http(404)) => None,
            Err(error) => return Err(error),
        };
        let auto = match self.auto_approve(conversation) {
            Ok(enabled) => enabled,
            Err(ApiError::Http(404)) => false,
            Err(error) => return Err(error),
        };
        Ok((plan, auto))
    }

    /// `GET /v1/conversations/{id}/activity`: the conversation's recent
    /// `turn.step` and `turn.memory` events, oldest first (0.61 reads it to
    /// rebuild per-reply traces). An older server without the route reads as
    /// no events.
    pub fn conversation_activity(&self, conversation: &str) -> Result<serde_json::Value, ApiError> {
        check_id(conversation)?;
        match self.get::<serde_json::Value>(
            &["v1", "conversations", conversation, "activity"],
            &[("limit", "200")],
        ) {
            Ok(body) if body.get("steps").is_none_or(serde_json::Value::is_array) => Ok(body),
            Ok(_) => Err(ApiError::InvalidResponse),
            Err(ApiError::Http(404)) => Ok(serde_json::json!({"steps": []})),
            Err(error) => Err(error),
        }
    }

    /// `GET /v1/conversations/{id}/auto-approve`.
    pub fn auto_approve(&self, conversation: &str) -> Result<bool, ApiError> {
        check_id(conversation)?;
        #[derive(Deserialize)]
        struct Envelope {
            enabled: bool,
        }
        let response: Envelope =
            self.get(&["v1", "conversations", conversation, "auto-approve"], &[])?;
        Ok(response.enabled)
    }

    /// Stop the owner's running turns in a conversation. The reply counts the
    /// turns that were marked; 0 means nothing was running.
    pub fn stop_conversation(&self, conversation: &str) -> Result<usize, ApiError> {
        check_id(conversation)?;
        #[derive(Deserialize)]
        struct Envelope {
            stopping: usize,
        }
        let response: Envelope = self.request::<Envelope, ()>(
            Method::POST,
            &["v1", "conversations", conversation, "cancel"],
            &[],
            None,
        )?;
        Ok(response.stopping)
    }

    /// `GET /v1/conversations/{id}/pins` (0.74.39): the pinned messages of
    /// one conversation, oldest pin first.
    pub fn conversation_pins(&self, conversation: &str) -> Result<Vec<PinEntry>, ApiError> {
        check_id(conversation)?;
        let listing: PinsListing = self.get(&["v1", "conversations", conversation, "pins"], &[])?;
        for pin in &listing.pins {
            check_id(&pin.id)?;
            if pin.content.chars().count() > 100_000 {
                return Err(ApiError::InvalidResponse);
            }
        }
        Ok(listing.pins)
    }

    /// `POST /v1/conversations/{id}/pins` (0.74.39). Returns false when the
    /// message was already pinned.
    pub fn pin_message(&self, conversation: &str, message_id: &str) -> Result<bool, ApiError> {
        check_id(conversation)?;
        check_id(message_id)?;
        #[derive(Serialize)]
        struct Body<'a> {
            message_id: &'a str,
        }
        #[derive(Deserialize)]
        struct Envelope {
            pinned: bool,
        }
        let response: Envelope = self.request(
            Method::POST,
            &["v1", "conversations", conversation, "pins"],
            &[],
            Some(&Body { message_id }),
        )?;
        Ok(response.pinned)
    }

    /// `DELETE /v1/conversations/{id}/pins/{message_id}` (0.74.39).
    pub fn unpin_message(&self, conversation: &str, message_id: &str) -> Result<bool, ApiError> {
        check_id(conversation)?;
        check_id(message_id)?;
        #[derive(Deserialize)]
        struct Envelope {
            removed: bool,
        }
        let response: Envelope = self.request::<Envelope, ()>(
            Method::DELETE,
            &["v1", "conversations", conversation, "pins", message_id],
            &[],
            None,
        )?;
        Ok(response.removed)
    }

    /// `POST /v1/conversations/{id}/branch` (0.74.39): a new direct chat
    /// branched from one message.
    pub fn branch_conversation(
        &self,
        conversation: &str,
        message_id: &str,
    ) -> Result<CreatedConversation, ApiError> {
        check_id(conversation)?;
        check_id(message_id)?;
        #[derive(Serialize)]
        struct Body<'a> {
            message_id: &'a str,
        }
        #[derive(Deserialize)]
        struct Envelope {
            conversation: CreatedConversation,
        }
        let response: Envelope = self.request(
            Method::POST,
            &["v1", "conversations", conversation, "branch"],
            &[],
            Some(&Body { message_id }),
        )?;
        check_id(&response.conversation.id)?;
        Ok(response.conversation)
    }

    /// `PUT /v1/conversations/{id}/auto-approve`: the owner's per-conversation
    /// switch. Returns the value the server stored.
    pub fn set_auto_approve(&self, conversation: &str, enabled: bool) -> Result<bool, ApiError> {
        check_id(conversation)?;
        #[derive(Serialize)]
        struct Body {
            enabled: bool,
        }
        #[derive(Deserialize)]
        struct Envelope {
            enabled: bool,
        }
        let response: Envelope = self.request(
            Method::PUT,
            &["v1", "conversations", conversation, "auto-approve"],
            &[],
            Some(&Body { enabled }),
        )?;
        Ok(response.enabled)
    }

    /// Transcribe one recorded audio note. The body is the raw recording; the
    /// transcript is model output and stays untrusted until the owner sends it.
    pub fn transcribe_audio(
        &self,
        filename: &str,
        bytes: &[u8],
    ) -> Result<Transcription, ApiError> {
        if bytes.is_empty() {
            return Err(ApiError::Validation("The recording is empty."));
        }
        if bytes.len() > MAX_AUDIO_BYTES {
            return Err(ApiError::Validation(
                "The recording is larger than the 20 MiB limit.",
            ));
        }
        if !valid_audio_filename(filename) {
            return Err(ApiError::Validation(
                "Recordings must be wav, mp3, mpeg, ogg, oga, opus, m4a, aac, flac or webm files.",
            ));
        }
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "audio", "transcribe"]);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header("X-Audio-Filename", filename)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut body = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        if body.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            // Keep a safe server-authored message for the owner-facing errors
            // (for example "audio is not configured"). Other statuses stay
            // numeric so the session keeps its token and back-off paths.
            if matches!(status.as_u16(), 400 | 404 | 409 | 422 | 503)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
                && let Some(message) = value.get("error").and_then(|value| value.as_str())
                && !message.is_empty()
                && message.len() <= 512
                && !message.chars().any(char::is_control)
            {
                return Err(ApiError::Rejected(message.to_owned()));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)
    }

    /// Download one artifact by content hash. Returns the server filename and
    /// the raw bytes (server cap: 100 MiB).
    pub fn artifact(&self, hash: &str) -> Result<(String, Vec<u8>), ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::Validation("Invalid artifact hash."));
        }
        self.fetch_file(&["v1", "artifacts", hash], hash, MAX_ARTIFACT_BYTES)
    }

    /// Download one artifact for an inline player (0.24), refused above
    /// `max_bytes`. A file the server says is larger is refused before its body
    /// is read; otherwise the read stops at the cap.
    pub fn artifact_capped(
        &self,
        hash: &str,
        max_bytes: u64,
    ) -> Result<(String, Vec<u8>), ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::Validation("Invalid artifact hash."));
        }
        self.fetch_file(&["v1", "artifacts", hash], hash, max_bytes)
    }

    /// Authenticated GET of a file route (artifact or own attachment). The
    /// filename comes from `content-disposition`. Bodies above `max_bytes` are
    /// refused.
    fn fetch_file(
        &self,
        route: &[&str],
        fallback: &str,
        max_bytes: u64,
    ) -> Result<(String, Vec<u8>), ApiError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(route);
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.expose_secret())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        if status.is_success() && response.content_length().is_some_and(|len| len > max_bytes) {
            return Err(ApiError::TooLarge);
        }
        let filename = response
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split("filename=\"").nth(1))
            .and_then(|value| value.split('"').next())
            .map(str::trim)
            .filter(|name| !name.is_empty() && name.chars().count() <= 256)
            .map(str::to_owned);
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::Transport)?;
        if bytes.len() as u64 > max_bytes {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            return Err(ApiError::Http(status.as_u16()));
        }
        let filename = filename.unwrap_or_else(|| format!("{fallback}.pdf"));
        Ok((filename, bytes.to_vec()))
    }

    /// Admin writes carry a safe server-authored message on rejection so the
    /// console can say what to fix instead of only "422".
    fn admin_request<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        route: &[&str],
        body: &B,
    ) -> Result<T, ApiError> {
        self.admin_request_query(method, route, &[], body)
    }

    fn admin_request_query<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        route: &[&str],
        query: &[(&str, &str)],
        body: &B,
    ) -> Result<T, ApiError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(route);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let response = self
            .client
            .request(method, url)
            .bearer_auth(self.token.expose_secret())
            .json(body)
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::Transport)?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            // Keep auth and rate-limit statuses intact for the session's
            // token-rejection and back-off paths. Other server errors may have
            // applied the write, so they must stay "unknown".
            if !matches!(status.as_u16(), 404 | 409 | 422) {
                return Err(ApiError::Http(status.as_u16()));
            }
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
                && let Some(message) = value.get("error").and_then(|value| value.as_str())
                && !message.is_empty()
                && message.len() <= 512
                && !message.chars().any(char::is_control)
            {
                return Err(ApiError::Rejected(message.to_owned()));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)
    }

    pub fn admin_add_provider(&self, request: &NewProvider) -> Result<AdminAck, ApiError> {
        if !valid_provider_id(&request.id)
            || request.models.is_empty()
            || request.models.len() > 256
            || request.models.iter().any(|model| !valid_model_id(model))
            || !valid_secret_name(&request.api_key_secret)
            || request.kind.is_empty()
            || request.kind.len() > 32
            || !request
                .kind
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            || request.base_url.is_empty()
            || request.base_url.len() > 2_048
            || request
                .api_key
                .as_deref()
                .is_some_and(|key| !valid_credential(key))
            || request
                .oauth_client_secret
                .as_deref()
                .is_some_and(|secret| !valid_credential(secret))
        {
            return Err(ApiError::Validation(
                "Check the provider id, kind, base URL, models, secret name and key.",
            ));
        }
        self.admin_request(Method::POST, &["v1", "admin", "providers"], request)
    }

    pub fn admin_remove_provider(&self, id: &str) -> Result<AdminAck, ApiError> {
        if !valid_provider_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        self.admin_request(
            Method::DELETE,
            &["v1", "admin", "providers", id],
            &serde_json::json!({}),
        )
    }

    pub fn admin_set_connector(
        &self,
        id: &str,
        update: &ConnectorUpdate,
    ) -> Result<AdminAck, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        for (role, value) in &update.values {
            if !matches!(
                role.as_str(),
                "client_id" | "client_secret" | "refresh_token" | "api_key"
            ) || !valid_credential(value)
            {
                return Err(ApiError::Validation(
                    "Check the connector credential values.",
                ));
            }
        }
        self.admin_request(Method::PUT, &["v1", "admin", "connectors", id], update)
    }

    fn checked_oauth_start(
        &self,
        path: &[&str],
        body: &serde_json::Value,
    ) -> Result<OAuthStart, ApiError> {
        let start: OAuthStart = self.admin_request(Method::POST, path, body)?;
        // The URL comes from the server: open only a plain https page, and
        // keep the one-time code to printable text.
        let page = Url::parse(&start.url).map_err(|_| ApiError::InvalidResponse)?;
        if page.scheme() != "https"
            || page.host_str().is_none()
            || !page.username().is_empty()
            || page.password().is_some()
            || !matches!(start.flow.as_str(), "pkce" | "device")
            || start.code.as_deref().is_some_and(|code| {
                code.is_empty() || code.len() > 32 || code.chars().any(char::is_control)
            })
        {
            return Err(ApiError::InvalidResponse);
        }
        Ok(start)
    }

    fn checked_oauth_complete(
        &self,
        path: &[&str],
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<AdminAck, ApiError> {
        self.admin_request(
            Method::POST,
            path,
            &serde_json::json!({
                "code": code,
                "verifier": verifier,
                "redirect_uri": redirect_uri,
            }),
        )
    }

    pub fn admin_oauth_start(
        &self,
        id: &str,
        body: &serde_json::Value,
    ) -> Result<OAuthStart, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        self.checked_oauth_start(&["v1", "admin", "providers", id, "oauth", "start"], body)
    }

    pub fn admin_oauth_complete(
        &self,
        id: &str,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<AdminAck, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        self.checked_oauth_complete(
            &["v1", "admin", "providers", id, "oauth", "complete"],
            code,
            verifier,
            redirect_uri,
        )
    }

    /// Save the signed-in account's own key for a provider.
    pub fn set_provider_key(&self, id: &str, api_key: &str) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        let _: serde_json::Value = self.admin_request(
            Method::PUT,
            &["v1", "providers", id, "key"],
            &serde_json::json!({ "api_key": api_key }),
        )?;
        Ok(())
    }

    /// Ask a provider for its live model list with the account's own key.
    pub fn test_provider(&self, id: &str) -> Result<ProviderTest, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        self.admin_request(
            Method::POST,
            &["v1", "providers", id, "test"],
            &serde_json::json!({}),
        )
    }

    /// Make a provider and model the account's default for new chats.
    pub fn set_default_route(&self, provider: &str, model: &str) -> Result<(), ApiError> {
        if !valid_id(provider) || !valid_model_id(model) {
            return Err(ApiError::Validation("Provider or model is not valid."));
        }
        let _: serde_json::Value = self.admin_request(
            Method::PUT,
            &["v1", "providers", "default-route"],
            &serde_json::json!({ "provider": provider, "model": model }),
        )?;
        Ok(())
    }

    /// The account's default route, when it chose one.
    pub fn default_route(&self) -> Result<Option<Selection>, ApiError> {
        #[derive(Deserialize)]
        struct Reply {
            selection: Option<Selection>,
        }
        let reply: Reply = self.get(&["v1", "providers", "default-route"], &[])?;
        Ok(reply.selection)
    }

    /// First leg of "Sign in with OpenRouter".
    pub fn provider_oauth_start(
        &self,
        id: &str,
        body: &serde_json::Value,
    ) -> Result<OAuthStart, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        self.checked_oauth_start(&["v1", "providers", id, "oauth", "start"], body)
    }

    /// Second leg: the server swaps the code for the account's own key and
    /// stores it. The key never comes back here.
    pub fn provider_oauth_complete(
        &self,
        id: &str,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Provider id is not valid."));
        }
        self.checked_oauth_complete(
            &["v1", "providers", id, "oauth", "complete"],
            code,
            verifier,
            redirect_uri,
        )
        .map(|_| ())
    }

    /// Add an API key as one more account for a provider. The server checks
    /// the key with one catalog call and recognises a key already held.
    pub fn add_provider_account(
        &self,
        provider: &str,
        label: &str,
        api_key: &str,
    ) -> Result<AccountAdded, ApiError> {
        check_id(provider)?;
        if !valid_credential(api_key) || !valid_account_label(label) {
            return Err(ApiError::Validation("Check the label and the API key."));
        }
        self.admin_request(
            Method::POST,
            &["v1", "providers", provider, "accounts"],
            &serde_json::json!({ "label": label, "api_key": api_key }),
        )
    }

    /// Change an account's label, priority or disabled state.
    pub fn patch_provider_account(
        &self,
        provider: &str,
        account: &str,
        patch: &AccountPatch,
    ) -> Result<(), ApiError> {
        check_id(provider)?;
        check_account_id(account)?;
        if patch
            .label
            .as_deref()
            .is_some_and(|l| !valid_account_label(l))
        {
            return Err(ApiError::Validation("Check the account label."));
        }
        let _: serde_json::Value = self.admin_request(
            Method::PATCH,
            &["v1", "providers", provider, "accounts", account],
            patch,
        )?;
        Ok(())
    }

    /// Remove an account and its sealed credential. Without `force` the
    /// server refuses while a bot pins the account.
    pub fn delete_provider_account(
        &self,
        provider: &str,
        account: &str,
        force: bool,
    ) -> Result<(), ApiError> {
        check_id(provider)?;
        check_account_id(account)?;
        let query: &[(&str, &str)] = if force { &[("force", "true")] } else { &[] };
        let _: serde_json::Value = self.admin_request_query(
            Method::DELETE,
            &["v1", "providers", provider, "accounts", account],
            query,
            &serde_json::json!({}),
        )?;
        Ok(())
    }

    /// Ask the provider for its model list with one account's credential.
    pub fn test_provider_account(
        &self,
        provider: &str,
        account: &str,
    ) -> Result<ProviderTest, ApiError> {
        check_id(provider)?;
        check_account_id(account)?;
        self.admin_request(
            Method::POST,
            &["v1", "providers", provider, "accounts", account, "test"],
            &serde_json::json!({}),
        )
    }

    /// One account's quota snapshot; `refresh` asks the provider again (the
    /// server allows that once per four minutes).
    pub fn provider_account_quota(
        &self,
        provider: &str,
        account: &str,
        refresh: bool,
    ) -> Result<serde_json::Value, ApiError> {
        check_id(provider)?;
        check_account_id(account)?;
        let query: &[(&str, &str)] = if refresh { &[("refresh", "1")] } else { &[] };
        self.request::<serde_json::Value, ()>(
            Method::GET,
            &["v1", "providers", provider, "accounts", account, "quota"],
            query,
            None,
        )
    }

    /// Begin a sign-in for a provider. The page it returns is opened in the
    /// system browser, so only a plain https page is accepted.
    pub fn provider_signin_start(
        &self,
        provider: &str,
        body: &serde_json::Value,
    ) -> Result<SigninStarted, ApiError> {
        check_id(provider)?;
        let started: SigninStarted = self.admin_request(
            Method::POST,
            &["v1", "providers", provider, "signin", "start"],
            body,
        )?;
        check_signin_started(started)
    }

    /// Finish a browser sign-in with the code the redirect carried (or pasted
    /// directly for a remote gateway).
    pub fn provider_signin_complete(
        &self,
        provider: &str,
        flow_id: &str,
        code: &str,
        redirect_uri: Option<&str>,
        verifier: &str,
    ) -> Result<SigninDone, ApiError> {
        check_id(provider)?;
        check_id(flow_id)?;
        let mut body = serde_json::json!({
            "flow_id": flow_id,
            "code": code,
        });
        if let Some(uri) = redirect_uri.map(str::trim).filter(|s| !s.is_empty()) {
            body["redirect_uri"] = serde_json::json!(uri);
        }
        if !verifier.trim().is_empty() {
            body["verifier"] = serde_json::json!(verifier);
        }
        self.admin_request(
            Method::POST,
            &["v1", "providers", provider, "signin", "complete"],
            &body,
        )
    }

    /// Finish a Claude Agent SDK gateway sign-in: a pasted `code#state`
    /// (`state` is `None`), or a browser redirect the desktop caught on the
    /// CLI's callback port (`state` from that redirect).
    pub fn provider_signin_complete_gateway(
        &self,
        provider: &str,
        flow_id: &str,
        code: &str,
        state: Option<&str>,
    ) -> Result<SigninDone, ApiError> {
        check_id(provider)?;
        check_id(flow_id)?;
        let mut body = serde_json::json!({
            "flow_id": flow_id,
            "code": code,
        });
        if let Some(state) = state.map(str::trim).filter(|s| !s.is_empty()) {
            body["state"] = serde_json::json!(state);
        }
        self.admin_request(
            Method::POST,
            &["v1", "providers", provider, "signin", "complete"],
            &body,
        )
    }

    /// Where one sign-in stands: pending, ok, denied or expired.
    pub fn provider_signin_status(
        &self,
        provider: &str,
        flow_id: &str,
    ) -> Result<SigninStatus, ApiError> {
        check_id(provider)?;
        check_id(flow_id)?;
        let status: SigninStatus =
            self.get(&["v1", "providers", provider, "signin", flow_id], &[])?;
        if !matches!(
            status.status.as_str(),
            "pending" | "ok" | "denied" | "expired"
        ) {
            return Err(ApiError::InvalidResponse);
        }
        Ok(status)
    }

    /// Check the status of a `claude-agent-sdk` loopback gateway.
    pub fn provider_gateway_status(&self, id: &str) -> Result<GatewayStatusResponse, ApiError> {
        check_id(id)?;
        self.get(&["v1", "providers", id, "gateway-status"], &[])
    }

    /// Generate or save the bearer token for a `claude-agent-sdk` gateway.
    pub fn provider_gateway_token(
        &self,
        id: &str,
        generate: bool,
        token: Option<&str>,
    ) -> Result<GatewayTokenResponse, ApiError> {
        check_id(id)?;
        let mut body = serde_json::json!({ "generate": generate });
        if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
            body["token"] = serde_json::json!(tok);
        }
        self.admin_request(
            Method::POST,
            &["v1", "providers", id, "gateway-token"],
            &body,
        )
    }

    /// Import the gateway host's existing Claude CLI login as an account.
    pub fn provider_gateway_import_cli(&self, id: &str) -> Result<SigninDone, ApiError> {
        check_id(id)?;
        self.admin_request(
            Method::POST,
            &["v1", "providers", id, "gateway-import-cli"],
            &serde_json::json!({}),
        )
    }

    /// Set a bot's route, fallbacks and auto-switch policy.
    pub fn put_bot_route(&self, bot: &str, update: &RouteUpdate) -> Result<(), ApiError> {
        if !valid_speaker(bot) {
            return Err(ApiError::Validation("Bot id is not valid."));
        }
        let _: serde_json::Value =
            self.admin_request(Method::PUT, &["v1", "bots", bot, "route"], update)?;
        Ok(())
    }

    /// The conversation's recorded route switches and, with `bot`, that bot's
    /// chain.
    pub fn route_events(
        &self,
        conversation: &str,
        bot: Option<&str>,
    ) -> Result<RouteEvents, ApiError> {
        check_id(conversation)?;
        let mut query = vec![("conversation", conversation)];
        if let Some(bot) = bot.filter(|bot| valid_speaker(bot)) {
            query.push(("bot", bot));
        }
        let events: RouteEvents = self.get(&["v1", "route-events"], &query)?;
        if events.events.len() > 200 {
            return Err(ApiError::InvalidResponse);
        }
        Ok(events)
    }

    pub fn admin_connector_oauth_start(
        &self,
        id: &str,
        body: &serde_json::Value,
    ) -> Result<OAuthStart, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        self.checked_oauth_start(&["v1", "admin", "connectors", id, "oauth", "start"], body)
    }

    pub fn admin_connector_oauth_complete(
        &self,
        id: &str,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<AdminAck, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        self.checked_oauth_complete(
            &["v1", "admin", "connectors", id, "oauth", "complete"],
            code,
            verifier,
            redirect_uri,
        )
    }

    /// Forget the acting account's sign-in for a connector (ElevenLabs).
    pub fn admin_connector_oauth_disconnect(&self, id: &str) -> Result<AdminAck, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        self.admin_request(
            Method::DELETE,
            &["v1", "admin", "connectors", id, "oauth"],
            &serde_json::json!({}),
        )
    }

    /// `DELETE /v1/admin/connectors/{id}/secrets`: remove the connector's
    /// saved server-wide credentials (e.g. the ElevenLabs API key). The
    /// server returns only the removed secret names, never values.
    pub fn admin_remove_connector_secrets(&self, id: &str) -> Result<(), ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        self.admin_request::<serde_json::Value, _>(
            Method::DELETE,
            &["v1", "admin", "connectors", id, "secrets"],
            &serde_json::json!({}),
        )?;
        Ok(())
    }

    /// `POST /v1/connectors/{id}/test` for per-user and global connectors.
    pub fn test_connector(&self, id: &str) -> Result<ConnectorTestResult, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        let mut result: ConnectorTestResult = self.request(
            Method::POST,
            &["v1", "connectors", id, "test"],
            &[],
            Some(&serde_json::json!({})),
        )?;
        result.id = id.to_owned();
        result.message.truncate(256);
        result.message.retain(|c| !c.is_control());
        Ok(result)
    }

    pub fn admin_test_connector(&self, id: &str) -> Result<ConnectorTestResult, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("Connector id is not valid."));
        }
        let mut result: ConnectorTestResult = self.admin_request(
            Method::POST,
            &["v1", "admin", "connectors", id, "test"],
            &serde_json::json!({}),
        )?;
        result.id = id.to_owned();
        result.message.truncate(256);
        result.message.retain(|c| !c.is_control());
        Ok(result)
    }

    pub fn admin_set_audio(&self, update: &AudioUpdate) -> Result<AdminAck, ApiError> {
        if update
            .transcription_model
            .as_deref()
            .is_some_and(|model| !valid_model_id(model))
            || update
                .understanding_model
                .as_deref()
                .is_some_and(|model| !valid_model_id(model))
        {
            return Err(ApiError::Validation("Check the audio model names."));
        }
        self.admin_request(Method::PUT, &["v1", "admin", "audio"], update)
    }

    pub fn voice_settings(&self) -> Result<VoiceSettings, ApiError> {
        self.request(Method::GET, &["v1", "settings", "voice"], &[], None::<&()>)
    }

    pub fn admin_set_voice(&self, update: &VoiceUpdate) -> Result<AdminAck, ApiError> {
        if update
            .speech_model
            .as_deref()
            .is_some_and(|model| !valid_model_id(model))
            || update
                .ocr_model
                .as_deref()
                .is_some_and(|model| !valid_model_id(model))
        {
            return Err(ApiError::Validation("Check the model names."));
        }
        if update
            .reply_mode
            .as_deref()
            .is_some_and(|mode| !matches!(mode, "text" | "voice"))
        {
            return Err(ApiError::Validation("Reply mode must be text or voice."));
        }
        self.admin_request(Method::PUT, &["v1", "settings", "voice"], update)
    }

    pub fn admin_set_bot_profile(
        &self,
        id: &str,
        update: &BotProfileUpdate,
    ) -> Result<AdminAck, ApiError> {
        if !valid_speaker(id) {
            return Err(ApiError::Validation("Bot id is not valid."));
        }
        let name = update.display_name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(ApiError::Validation(
                "Bot display name must be 1–64 visible characters.",
            ));
        }
        if update.description.chars().count() > 2_000
            || update
                .description
                .chars()
                .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
        {
            return Err(ApiError::Validation(
                "Bot description is too long or contains control characters.",
            ));
        }
        if update.avatar.chars().count() > 16 || update.avatar.chars().any(char::is_control) {
            return Err(ApiError::Validation(
                "Bot avatar must be a short label or emoji.",
            ));
        }
        let mut update = update.clone();
        update.display_name = name.to_owned();
        self.admin_request(Method::PUT, &["v1", "admin", "bots", id], &update)
    }

    pub fn admin_restart(&self) -> Result<AdminRestart, ApiError> {
        self.admin_request(
            Method::POST,
            &["v1", "admin", "restart"],
            &serde_json::json!({"confirm": true}),
        )
    }
}

/// Client for the public sign-in entry points. It never sends a bearer token:
/// the caller by definition has no session yet, and a stale token must not
/// travel to an endpoint that does not need it.
pub struct PublicApiClient {
    client: Client,
    endpoint: Url,
}

impl PublicApiClient {
    pub fn new(endpoint: Url) -> Result<Self, ApiError> {
        validate_endpoint(endpoint.as_str())?;
        let client = build_http_client(&endpoint)?;
        Ok(Self { client, endpoint })
    }

    fn request<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        route: &[&str],
        body: Option<&B>,
    ) -> Result<T, ApiError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(route);
        let mut request = self.client.request(method, url);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().map_err(|_| ApiError::Transport)?;
        note_rate_limit(&response);
        let status = response.status();
        if !status.is_success() {
            return Err(ApiError::Http(status.as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE)
        {
            return Err(ApiError::TooLarge);
        }
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::Transport)?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)
    }

    /// `POST /v1/auth/login/start`: start the browser flow and return the
    /// provider's authorization URL. The loopback `return_to`, the PKCE
    /// challenge and the client state travel together; the invite code is
    /// optional and is only consumed by the server at the callback.
    pub fn auth_login_start(
        &self,
        provider: &str,
        invite_code: Option<&str>,
        handoff: &HandoffStart<'_>,
    ) -> Result<String, ApiError> {
        if !valid_auth_provider_id(provider) {
            return Err(ApiError::Validation(
                "Choose a sign-in provider from the server list.",
            ));
        }
        let invite_code = invite_code.map(str::trim).filter(|code| !code.is_empty());
        if invite_code.is_some_and(|code| code.len() > 256 || code.chars().any(char::is_control)) {
            return Err(ApiError::Validation(
                "Invite codes are 1–256 characters, without control characters.",
            ));
        }
        if !valid_handoff_return_to(handoff.return_to)
            || !base64url_text(handoff.challenge, 43, 128)
            || !(16..=128).contains(&handoff.client_state.len())
            || !handoff.client_state.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(ApiError::Validation(
                "The sign-in request is not valid. Restart SeraBot.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            provider: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            invite_code: Option<&'a str>,
            return_to: &'a str,
            handoff_challenge: &'a str,
            client_state: &'a str,
        }
        #[derive(Deserialize)]
        struct Start {
            url: String,
        }
        let start: Start = self.request(
            Method::POST,
            &["v1", "auth", "login", "start"],
            Some(&Body {
                provider,
                invite_code,
                return_to: handoff.return_to,
                handoff_challenge: handoff.challenge,
                client_state: handoff.client_state,
            }),
        )?;
        check_login_url(&start.url)
    }

    /// `POST /v1/auth/handoff`: trade the one-time handoff code and the PKCE
    /// verifier for the session token. A wrong verifier, a reused code and an
    /// expired code all answer `400` and burn the handoff.
    pub fn auth_handoff(&self, handoff: &str, verifier: &str) -> Result<SignedIn, ApiError> {
        if !(1..=512).contains(&handoff.len()) || !handoff.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(ApiError::Validation(
                "The sign-in redirect carried an invalid code. Start again.",
            ));
        }
        if !base64url_text(verifier, 43, 128) {
            return Err(ApiError::Validation(
                "The sign-in request is not valid. Restart SeraBot.",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            handoff: &'a str,
            verifier: &'a str,
        }
        #[derive(Deserialize)]
        struct Response {
            token: String,
            #[serde(default)]
            expires_at: Option<String>,
            user: AuthUser,
        }
        let mut response: Response = self.request(
            Method::POST,
            &["v1", "auth", "handoff"],
            Some(&Body { handoff, verifier }),
        )?;
        let mut token = std::mem::take(&mut response.token);
        let expiry_ok = response
            .expires_at
            .as_deref()
            .is_none_or(|stamp| bounded_text(stamp, 64));
        let user = check_auth_user(response.user);
        match user {
            Ok(user) if valid_token(&token) && expiry_ok => Ok(SignedIn {
                token: SecretString::new(token),
                expires_at: response.expires_at,
                user,
            }),
            _ => {
                token.zeroize();
                Err(ApiError::InvalidResponse)
            }
        }
    }
}

/// An account id as the server issues it: letters, digits, `_` and `-`.
/// The account list of one provider: a handful of short rows.
fn valid_accounts(accounts: &[ProviderAccount]) -> bool {
    accounts.len() <= 32
        && accounts.iter().all(|account| {
            check_account_id(&account.id).is_ok()
                && account.label.chars().count() <= 128
                && !account.label.chars().any(char::is_control)
                && account.status.len() <= 32
                && account.auth_kind.len() <= 32
        })
}

fn check_account_id(id: &str) -> Result<(), ApiError> {
    if (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(())
    } else {
        Err(ApiError::Validation("Account id is not valid."))
    }
}

/// The longest account label the server keeps.
pub const MAX_ACCOUNT_LABEL_CHARS: usize = 64;

/// A label for an account: empty (the server names it) or plain text.
pub fn valid_account_label(label: &str) -> bool {
    label.chars().count() <= MAX_ACCOUNT_LABEL_CHARS && !label.chars().any(char::is_control)
}

/// A started sign-in is shown to the member and its page is opened, so the
/// server's text is bounded and the page must be a plain https URL.
fn check_signin_started(started: SigninStarted) -> Result<SigninStarted, ApiError> {
    let page = Url::parse(&started.url).map_err(|_| ApiError::InvalidResponse)?;
    if page.scheme() != "https"
        || page.host_str().is_none()
        || !page.username().is_empty()
        || page.password().is_some()
        || !matches!(started.flow.as_str(), "pkce" | "device")
        || !valid_id(&started.flow_id)
        || started.expires_in == 0
        || started.expires_in > 3_600
        || started.interval.is_some_and(|secs| secs > 120)
        || started.user_code.as_deref().is_some_and(|code| {
            code.is_empty() || code.len() > 32 || code.chars().any(char::is_control)
        })
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(started)
}

fn check_id(id: &str) -> Result<(), ApiError> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(ApiError::Validation(
            "IDs must be 1–128 ASCII letters, digits, underscores, colons or hyphens.",
        ))
    }
}

/// A bot name for the collection-assignment routes: the server only requires a
/// non-empty name of at most 128 characters (it is a path segment, so the
/// client percent-encodes it).
fn check_bot_name(name: &str) -> Result<(), ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 {
        return Err(ApiError::Validation("Invalid bot name."));
    }
    Ok(())
}

/// A document/collection id for the Pillar 2 routes (0.75.4). Mirrors the
/// server's `validate_id`, which — unlike the older [`valid_id`] — also allows
/// `.`; citation handles are parsed with the same alphabet, so the client must
/// not reject an id the server would accept.
fn check_scope_id(id: &str) -> Result<(), ApiError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
    {
        return Err(ApiError::Validation("Invalid id."));
    }
    Ok(())
}

/// The browser leg must be a plain HTTPS page. The console opens it in the
/// system browser, so no other scheme is ever accepted.
fn check_login_url(raw: &str) -> Result<String, ApiError> {
    if raw.len() > 8_192 {
        return Err(ApiError::InvalidResponse);
    }
    let url = Url::parse(raw).map_err(|_| ApiError::InvalidResponse)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(raw.to_owned())
}

fn check_telegram_status(status: TelegramStatus) -> Result<TelegramStatus, ApiError> {
    if status.telegram_user_id.is_some_and(|id| id <= 0)
        || status.telegram_chat_id.is_some_and(|id| id <= 0)
        || status
            .linked_at
            .as_deref()
            .is_some_and(|stamp| !bounded_text(stamp, 64))
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(status)
}

fn check_telegram_link(link: TelegramLink) -> Result<TelegramLink, ApiError> {
    if !(1..=128).contains(&link.code.len())
        || !link.code.bytes().all(|byte| byte.is_ascii_graphic())
        || link
            .expires_at
            .as_deref()
            .is_some_and(|stamp| !bounded_text(stamp, 64))
        || link
            .instructions
            .as_deref()
            .is_some_and(|text| !bounded_text(text, 512))
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(link)
}

fn check_room(conversation: &str) -> Result<(), ApiError> {
    if is_room_conversation(conversation) {
        Ok(())
    } else {
        Err(ApiError::Validation(
            "Only room conversations carry a team.",
        ))
    }
}

fn bounded_text(value: &str, max_chars: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max_chars && !value.chars().any(char::is_control)
}

fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= 256 && cursor.bytes().all(|byte| byte.is_ascii_graphic())
}

pub fn valid_conversation_title(title: &str) -> bool {
    let title = title.trim();
    !title.is_empty()
        && title.chars().count() <= MAX_CONVERSATION_TITLE_CHARS
        && !title.chars().any(char::is_control)
}

/// A plugin slug: lowercase letters, digits and dashes, 1 to 64 characters.
fn valid_slug_id(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn check_slug(slug: &str) -> Result<(), ApiError> {
    if valid_slug_id(slug) {
        Ok(())
    } else {
        Err(ApiError::Validation("That plugin name is not valid."))
    }
}

fn check_bot_chat(chat: &crate::bot_chats::BotChat) -> Result<(), ApiError> {
    if !valid_id(&chat.id)
        || chat.title.as_deref().is_some_and(|title| {
            title.chars().count() > MAX_CONVERSATION_TITLE_CHARS
                || title.chars().any(char::is_control)
        })
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(())
}

fn check_conversation_summary(conversation: &ConversationSummary) -> Result<(), ApiError> {
    if !valid_id(&conversation.id)
        || conversation
            .title
            .as_deref()
            .is_some_and(|title| !valid_conversation_title(title))
        || !bounded_text(&conversation.created_at, 64)
        || !bounded_text(&conversation.updated_at, 64)
        || conversation
            .last_message_at
            .as_deref()
            .is_some_and(|stamp| !bounded_text(stamp, 64))
        || conversation
            .archived_at
            .as_deref()
            .is_some_and(|stamp| !bounded_text(stamp, 64))
        || conversation.unread_count < 0
        || conversation.last_message.as_ref().is_some_and(|last| {
            !matches!(last.role.as_str(), "user" | "assistant")
                || last.text.chars().count() > 200
                || last.text.chars().any(char::is_control)
        })
    {
        return Err(ApiError::InvalidResponse);
    }
    let parent = conversation.parent_id.as_deref();
    let valid = match conversation.kind.as_str() {
        "section" => {
            valid_conversation_parent(ConversationKind::Section, parent).is_ok()
                && !conversation.accepts_turns
        }
        "group" => {
            valid_conversation_parent(ConversationKind::Group, parent).is_ok()
                && !conversation.accepts_turns
        }
        "direct" => {
            valid_conversation_parent(ConversationKind::Direct, parent).is_ok()
                && conversation.accepts_turns
        }
        "room" => {
            valid_conversation_parent(ConversationKind::Room, parent).is_ok()
                && conversation.accepts_turns
        }
        // Legacy rows predate kinds and are direct chats.
        "legacy" => parent.is_none() && conversation.accepts_turns,
        // A newer server may add kinds. Accept them as opaque threads instead
        // of failing the whole directory.
        _ => parent.is_none_or(valid_id),
    };
    if valid {
        Ok(())
    } else {
        Err(ApiError::InvalidResponse)
    }
}

pub fn valid_memory_kind(kind: &str) -> bool {
    MEMORY_KINDS.contains(&kind)
}

pub fn valid_memory_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn valid_task_id(id: &str) -> bool {
    valid_memory_id(id)
}

pub fn valid_sync_provider(provider: &str) -> bool {
    matches!(
        provider,
        "none" | "google_tasks" | "microsoft_todo" | "google_calendar" | "outlook_calendar"
    )
}

pub fn valid_memory_content(content: &str) -> bool {
    let content = content.trim();
    !content.is_empty()
        && content.chars().count() <= MAX_MEMORY_CONTENT_CHARS
        && !content
            .chars()
            .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
}

pub fn valid_memory_source(source: &str) -> bool {
    let source = source.trim();
    !source.is_empty()
        && source.chars().count() <= MAX_MEMORY_SOURCE_CHARS
        && !source.chars().any(char::is_control)
}

fn check_memory(memory: &MemoryEntry) -> Result<(), ApiError> {
    if !valid_memory_id(&memory.id)
        || !valid_memory_kind(&memory.kind)
        || !valid_memory_content(&memory.content)
        || !valid_memory_source(&memory.source)
        || !bounded_text(&memory.created_at, 64)
        || !bounded_text(&memory.updated_at, 64)
        || !matches!(
            memory.origin.as_str(),
            "" | "explicit" | "extracted" | "mem0"
        )
        || !matches!(
            memory.status.as_str(),
            "" | "active" | "superseded" | "pending"
        )
        || memory
            .bot
            .as_deref()
            .is_some_and(|bot| !bounded_text(bot, 64))
        || !memory.importance.is_finite()
        || !(0.0..=1.0).contains(&memory.importance)
        || memory
            .last_recalled_at
            .as_deref()
            .is_some_and(|value| !bounded_text(value, 64))
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(())
}

fn valid_secret_map(secrets: &BTreeMap<String, SecretStatus>) -> bool {
    secrets.len() <= 8
        && secrets.iter().all(|(key, secret)| {
            bounded_text(key, 64)
                // The name is display-only (the console never sends it back),
                // so any bounded, control-free label is accepted. A stricter
                // charset rejected the whole list over one label (0.13.0).
                && secret
                    .name
                    .as_deref()
                    .is_none_or(|name| bounded_text(name, 128))
        })
}

fn check_task(task: Task) -> Result<Task, ApiError> {
    if valid_id(&task.id) {
        Ok(task)
    } else {
        Err(ApiError::InvalidResponse)
    }
}

fn bounded_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn safe_fleet_file(path: &str, id: &str, ext: &str) -> bool {
    if path.len() > 256
        || path.contains('\\')
        || path.contains(':')
        || path.contains("..")
        || path.starts_with('/')
        || path.contains("//")
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
    {
        return false;
    }
    let Some((dir, file)) = path.rsplit_once('/') else {
        return false;
    };
    !dir.is_empty() && file == format!("{id}.{ext}")
}

fn check_created_bot(bot: CreatedBot, id: &str) -> Result<CreatedBot, ApiError> {
    if bot.id != id
        || bot.enabled
        || bot.live
        || bot.role != "specialist"
        || bot.tools.len() > MAX_SCAFFOLD_TOOLS
        || bot.skills.len() > MAX_SCAFFOLD_SKILLS
        || bot.require_approval.len() > MAX_SCAFFOLD_TOOLS
        || !safe_fleet_file(&bot.bot_file, id, "toml")
        || !safe_fleet_file(&bot.prompt_file, id, "txt")
        || bot
            .tools
            .iter()
            .any(|tool| tool == "delegate" || !bounded_name(tool))
        || bot.skills.iter().any(|skill| !valid_skill_id(skill))
        || bot
            .require_approval
            .iter()
            .any(|tool| !bounded_name(tool) || !bot.tools.iter().any(|listed| listed == tool))
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(bot)
}

fn check_bot_detail(detail: BotDetail) -> Result<BotDetail, ApiError> {
    let bad = !valid_speaker(&detail.id)
        || detail.display_name.is_empty()
        || detail.display_name.chars().count() > 64
        || detail.display_name.chars().any(char::is_control)
        || !valid_speaker(&detail.role)
        || detail.description.chars().count() > MAX_BOT_DESCRIPTION_CHARS
        || detail
            .description
            .chars()
            .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
        || detail.avatar.chars().count() > 16
        || detail.avatar.chars().any(char::is_control)
        || !bounded_text(&detail.provider, 64)
        || (!detail.model.is_empty() && !valid_model_id(&detail.model))
        || detail
            .fallback_provider
            .as_deref()
            .is_some_and(|provider| !bounded_text(provider, 64))
        || detail
            .fallback_model
            .as_deref()
            .is_some_and(|model| !valid_model_id(model))
        || detail.routing_classes.len() > MAX_BOT_CONFIG_ITEMS
        || detail
            .routing_classes
            .iter()
            .any(|class| !bounded_text(class, 64))
        || detail.instructions.as_deref().is_some_and(|text| {
            text.chars().count() > MAX_BOT_INSTRUCTIONS_CHARS
                || text
                    .chars()
                    .any(|c| c != '\n' && c != '\r' && c != '\t' && c.is_control())
        })
        || detail.instructions_bytes > MAX_BOT_INSTRUCTIONS_BYTES
        || detail.skills.len() > MAX_BOT_CONFIG_ITEMS
        || detail.tools.len() > MAX_BOT_CONFIG_ITEMS
        || detail.require_approval.len() > MAX_BOT_CONFIG_ITEMS
        || detail.tools.iter().any(|tool| !valid_tool_id(tool))
        || detail.skills.iter().any(|skill| !valid_speaker(skill))
        || detail.packs.len() > 32
        || detail.packs.iter().any(|pack| !valid_pack_id(pack))
        || detail
            .require_approval
            .iter()
            .any(|tool| !valid_tool_id(tool) || !detail.tools.iter().any(|listed| listed == tool))
        || detail.memory_count < 0
        || detail.artifact_count < 0
        || detail
            .browser_profile
            .as_deref()
            .is_some_and(|profile| !valid_profile_id(profile));
    if bad {
        return Err(ApiError::InvalidResponse);
    }
    Ok(detail)
}

fn usage_counts_ok(
    calls: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    total_tokens: i64,
) -> bool {
    calls >= 0 && prompt_tokens >= 0 && completion_tokens >= 0 && total_tokens >= 0
}

fn check_usage_report(report: UsageReport) -> Result<UsageReport, ApiError> {
    let totals_ok = usage_counts_ok(
        report.totals.calls,
        report.totals.prompt_tokens,
        report.totals.completion_tokens,
        report.totals.total_tokens,
    );
    let quota_ok = report.quota.daily_tasks.limit == 0
        || (report.quota.daily_tasks.used >= 0
            && report.quota.daily_tasks.limit > 0
            && report.quota.daily_tasks.limit <= 10_000);
    let bad = !totals_ok
        || !quota_ok
        || report.per_day.len() > MAX_USAGE_DAYS as usize + 1
        || report.per_bot.len() > MAX_BOT_CONFIG_ITEMS
        || report.per_model.len() > 100
        || report.tools.len() > 100
        || report.per_model.iter().any(|row| {
            !usage_counts_ok(
                row.calls,
                row.prompt_tokens,
                row.completion_tokens,
                row.total_tokens,
            ) || !bounded_text(&row.model, 200)
                || !bounded_text(&row.provider, 200)
        })
        || report
            .tools
            .iter()
            .any(|row| row.completed < 0 || row.failed < 0 || !bounded_text(&row.tool, 200))
        || report.per_day.iter().any(|bucket| {
            !usage_counts_ok(
                bucket.calls,
                bucket.prompt_tokens,
                bucket.completion_tokens,
                bucket.total_tokens,
            ) || bucket
                .day
                .as_deref()
                .is_none_or(|day| !bounded_text(day, 16))
                || bucket.bot.is_some()
        })
        || report.per_bot.iter().any(|bucket| {
            !usage_counts_ok(
                bucket.calls,
                bucket.prompt_tokens,
                bucket.completion_tokens,
                bucket.total_tokens,
            ) || bucket.bot.as_deref().is_none_or(|bot| !valid_speaker(bot))
                || bucket.day.is_some()
        });
    if bad {
        return Err(ApiError::InvalidResponse);
    }
    Ok(report)
}

fn check_created_conversation(
    node: CreatedConversation,
    kind: ConversationKind,
    slug: &str,
    parent_id: Option<&str>,
) -> Result<CreatedConversation, ApiError> {
    let Some(expected_id) = conversation_node_id(kind, slug) else {
        return Err(ApiError::InvalidResponse);
    };
    if node.id != expected_id
        || node.kind != kind.as_str()
        || node.accepts_turns != kind.accepts_turns()
        || node.parent_id.as_deref() != parent_id
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(node)
}

fn bounded_skill_label(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 128
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
}

fn safe_skill_file(path: &str, id: &str) -> bool {
    let nested = format!("/{id}/SKILL.md");
    let flat = format!("{id}/SKILL.md");
    (path.ends_with(&nested) || path == flat)
        && path.len() <= 256
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && !path.contains("..")
        && !path.contains("//")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
}

fn check_created_skill(skill: CreatedSkill, id: &str) -> Result<CreatedSkill, ApiError> {
    if skill.id != id
        || skill.live
        || !bounded_skill_label(&skill.name)
        || skill.description.chars().count() > MAX_SKILL_DESCRIPTION_CHARS
        || skill.description.chars().any(|c| c.is_control())
        || !safe_skill_file(&skill.file, id)
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(skill)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(kind: &str, accepts_turns: bool) -> ConversationSummary {
        ConversationSummary {
            id: "windows-owner".into(),
            kind: kind.into(),
            parent_id: None,
            title: Some("Owner".into()),
            created_at: "2026-10-29T10:00:00.000Z".into(),
            updated_at: "2026-10-29T10:00:00.000Z".into(),
            last_message_at: None,
            archived_at: None,
            unread_count: 0,
            accepts_turns,
            last_message: None,
            avatar_version: None,
            branched_from: None,
            branch_count: 0,
        }
    }

    #[test]
    fn catalog_reads_thinking_levels_and_older_servers_omit_them() {
        let catalog: Catalog = serde_json::from_str(
            r#"{"providers":[],"entries":[{"provider":"default","model":"m","thinking":["off","high"]}],
               "selection":{"provider":"default","model":"m"},
               "thinking":{"level":"high","levels":["off","high"]}}"#,
        )
        .unwrap();
        assert_eq!(catalog.thinking.level.as_deref(), Some("high"));
        assert_eq!(catalog.thinking.levels, ["off", "high"]);
        assert_eq!(catalog.entries[0].thinking, ["off", "high"]);
        let old: Catalog =
            serde_json::from_str(r#"{"providers":[],"selection":{"provider":"auto","model":""}}"#)
                .unwrap();
        assert!(old.thinking.levels.is_empty() && old.thinking.level.is_none());
        assert_eq!(thinking_label("xhigh"), "Extra high");
        assert_eq!(thinking_label("bogus"), "Default");
    }

    #[test]
    fn admin_inputs_reject_reserved_ids_and_unsafe_values() {
        assert!(valid_provider_id("work"));
        assert!(!valid_provider_id("auto"));
        assert!(!valid_provider_id("default"));
        assert!(!valid_provider_id("work/../etc"));
        assert!(valid_secret_name("WORK_API_KEY"));
        assert!(!valid_secret_name("bad name"));
        assert!(valid_credential("synthetic-key-123"));
        assert!(!valid_credential("bad\nvalue"));
        assert!(valid_model_id("mistral-large-latest"));
        assert!(!valid_model_id("bad\nmodel"));
    }

    #[test]
    fn legacy_and_future_kinds_never_break_the_directory() {
        assert!(check_conversation_summary(&summary("legacy", true)).is_ok());
        assert!(check_conversation_summary(&summary("future-kind", true)).is_ok());
        assert!(check_conversation_summary(&summary("section", true)).is_err());
        assert!(check_conversation_summary(&summary("direct", false)).is_err());
        assert_eq!(summary("legacy", true).normalized_kind(), "direct");
    }

    #[test]
    fn team_members_stay_on_the_safe_subset() {
        assert!(valid_team_member("analyst"));
        assert!(valid_team_member("maker-2"));
        assert!(!valid_team_member("main"));
        assert!(!valid_team_member(""));
        assert!(!valid_team_member("Analyst"));
        assert!(!valid_team_member("../analyst"));
        assert!(!valid_team_member("con"));

        assert!(validate_team_members(&["analyst".into()]).is_ok());
        assert!(
            validate_team_members(&["analyst".into(), "maker".into(), "watcher".into()]).is_ok()
        );
        assert!(validate_team_members(&[]).is_err());
        assert!(validate_team_members(&["main".into()]).is_err());
        assert!(validate_team_members(&["analyst".into(), "analyst".into()]).is_err());
        assert!(validate_team_members(&["Analyst".into()]).is_err());
        assert!(
            validate_team_members(&[
                "a".into(),
                "b".into(),
                "c".into(),
                "d".into(),
                "e".into(),
                "f".into()
            ])
            .is_err()
        );
    }

    #[test]
    fn team_mode_round_trips_the_server_wire_values() {
        assert_eq!(
            serde_json::to_string(&TeamMode::Selected).unwrap(),
            "\"selected\""
        );
        assert_eq!(serde_json::to_string(&TeamMode::All).unwrap(), "\"all\"");
        assert_eq!(
            serde_json::from_str::<TeamMode>("\"selected\"").unwrap(),
            TeamMode::Selected
        );
        assert_eq!(
            serde_json::from_str::<TeamMode>("\"all\"").unwrap(),
            TeamMode::All
        );
        assert!(serde_json::from_str::<TeamMode>("\"everyone\"").is_err());
        assert_eq!(TeamMode::Selected.as_str(), "selected");
        assert_eq!(TeamMode::All.as_str(), "all");
    }

    #[test]
    fn team_reads_the_server_shape_including_a_member_that_is_not_live() {
        let team: Team = serde_json::from_str(
            r#"{"conversation_id":"room:review",
                "mode":"selected",
                "members":[{"bot":"analyst","role":"specialist","enabled":true,"live":true}],
                "max_members":5}"#,
        )
        .unwrap();
        assert_eq!(team.conversation_id, "room:review");
        assert_eq!(team.mode, TeamMode::Selected);
        assert_eq!(team.members.len(), 1);
        assert_eq!(team.members[0].bot, "analyst");
        assert_eq!(team.members[0].role, "specialist");
        assert!(team.members[0].enabled);
        assert!(team.members[0].live);

        let offline: Team = serde_json::from_str(
            r#"{"conversation_id":"room:review",
                "mode":"all",
                "members":[{"bot":"maker","role":"specialist","enabled":true,"live":false}]}"#,
        )
        .unwrap();
        assert_eq!(offline.mode, TeamMode::All);
        assert!(!offline.members[0].live);
        assert!(offline.members[0].enabled);
        assert_eq!(offline.rules, "");

        let with_rules: Team = serde_json::from_str(
            r#"{"conversation_id":"room:review",
                "mode":"all","rules":"Cite sources.",
                "members":[{"bot":"maker","role":"specialist","enabled":true,"live":false}]}"#,
        )
        .unwrap();
        assert_eq!(with_rules.rules, "Cite sources.");
    }

    #[test]
    fn library_reads_the_server_shape() {
        #[derive(Deserialize)]
        struct Env {
            artifacts: Vec<LibraryEntry>,
        }
        let parsed: Env = serde_json::from_str(
            r#"{"artifacts":[{"action_id":"act-1","tool":"deck_render",
                "hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "filename":"deck.pdf","title":"Q3 Deck","created_at":"2026-10-29T10:00:00.000Z"}]}"#,
        )
        .unwrap();
        assert_eq!(parsed.artifacts.len(), 1);
        assert_eq!(parsed.artifacts[0].tool, "deck_render");
        assert_eq!(parsed.artifacts[0].filename.as_deref(), Some("deck.pdf"));
    }

    #[test]
    fn library_doc_preview_parses_and_bounds() {
        let pptx = LibraryDocPreview::parse(&serde_json::json!({
            "kind": "pptx",
            "slide_count": 2,
            "truncated": false,
            "slides": [
                {"slide": 1, "title": "Cover\u{7}", "text": "Hello\nworld"},
                {"slide": 2, "title": "  ", "text": "x".repeat(MAX_DOC_SLIDE_CHARS + 100)}
            ]
        }))
        .unwrap();
        assert_eq!(pptx.kind, "pptx");
        assert_eq!(pptx.slide_count, Some(2));
        assert!(!pptx.truncated);
        assert_eq!(pptx.slides.len(), 2);
        assert_eq!(pptx.slides[0].index, 1);
        assert_eq!(pptx.slides[0].title.as_deref(), Some("Cover"));
        assert_eq!(pptx.slides[0].text, "Hello\nworld");
        assert!(pptx.slides[1].title.is_none());
        assert_eq!(pptx.slides[1].text.chars().count(), MAX_DOC_SLIDE_CHARS);

        let xlsx = LibraryDocPreview::parse(&serde_json::json!({
            "kind": "xlsx",
            "sheets": [
                {"name": "Revenue", "rows": [["Month", "Amount"], ["Jan", 1200]]}
            ]
        }))
        .unwrap();
        assert_eq!(xlsx.sheets.len(), 1);
        assert_eq!(xlsx.sheets[0].name, "Revenue");
        assert_eq!(xlsx.sheets[0].rows[1][1], "1200");

        // Wrong kind, missing kind, and oversized collections are refused
        // or capped, never passed through unbounded.
        assert!(LibraryDocPreview::parse(&serde_json::json!({"kind": "pdf"})).is_none());
        assert!(LibraryDocPreview::parse(&serde_json::json!({"slides": []})).is_none());
        let many = LibraryDocPreview::parse(&serde_json::json!({
            "kind": "pptx",
            "slides": (0..MAX_DOC_SLIDES + 50)
                .map(|i| serde_json::json!({"index": i, "text": "s"}))
                .collect::<Vec<_>>()
        }))
        .unwrap();
        assert_eq!(many.slides.len(), MAX_DOC_SLIDES);
    }

    #[test]
    fn transcription_reads_the_server_shape() {
        let transcription: Transcription =
            serde_json::from_str(r#"{"text":"hello there","filename":"note.webm","bytes":1234}"#)
                .unwrap();
        assert_eq!(transcription.text, "hello there");
        assert_eq!(transcription.filename, "note.webm");
        assert_eq!(transcription.bytes, 1234);
    }

    #[test]
    fn recording_names_are_bounded_and_use_the_server_allowlist() {
        assert!(valid_audio_filename("note.webm"));
        assert!(valid_audio_filename("note.WEBM"));
        assert!(valid_audio_filename("note.m4a"));
        assert!(!valid_audio_filename("note.txt"));
        assert!(!valid_audio_filename("note"));
        assert!(!valid_audio_filename("../note.webm"));
        assert!(!valid_audio_filename("notes/note.webm"));
        assert!(!valid_audio_filename("note.webm\r\n"));
        assert!(!valid_audio_filename(""));
    }

    #[test]
    fn bot_detail_reads_the_server_shape_and_defaults_optional_fields() {
        let detail: BotDetail = serde_json::from_str(
            r#"{
                "id":"analyst",
                "display_name":"Analyst",
                "role":"specialist",
                "description":"Numbers and citations.",
                "avatar":"A",
                "enabled":true,
                "provider":"mistral",
                "model":"mistral-large-latest",
                "fallback_provider":"openai",
                "fallback_model":"gpt-5",
                "routing_classes":["code","finance"],
                "instructions":"Be precise.\nCite sources.",
                "instructions_bytes":24,
                "skills":["ask"],
                "tools":["rag_search","xlsx_analyze"],
                "require_approval":["xlsx_analyze"],
                "memory_count":3,
                "artifact_count":1
            }"#,
        )
        .unwrap();
        assert_eq!(detail.id, "analyst");
        assert_eq!(detail.fallback_model.as_deref(), Some("gpt-5"));
        assert_eq!(detail.routing_classes.len(), 2);
        assert_eq!(detail.instructions_bytes, 24);
        assert!(check_bot_detail(detail).is_ok());

        // An older server that omits the optional fields still parses.
        let minimal: BotDetail = serde_json::from_str(
            r#"{"id":"main","display_name":"Main","role":"orchestrator",
                "description":"","avatar":"","enabled":true,
                "provider":"auto","model":""}"#,
        )
        .unwrap();
        assert_eq!(minimal.fallback_provider, None);
        assert_eq!(minimal.instructions, None);
        assert!(minimal.routing_classes.is_empty());
        assert_eq!(minimal.memory_count, 0);
        assert!(check_bot_detail(minimal).is_ok());
    }

    #[test]
    fn bot_detail_rejects_unsafe_server_values() {
        let base = serde_json::json!({
            "id":"analyst","display_name":"Analyst","role":"specialist",
            "description":"ok","avatar":"A","enabled":true,
            "provider":"mistral","model":"mistral-large-latest"
        });
        let parse = |value: serde_json::Value| {
            check_bot_detail(serde_json::from_value::<BotDetail>(value).unwrap())
        };
        assert!(parse(base.clone()).is_ok());

        let mut wrong_id = base.clone();
        wrong_id["id"] = serde_json::json!("../analyst");
        assert!(parse(wrong_id).is_err());

        let mut control_name = base.clone();
        control_name["display_name"] = serde_json::json!("Bad\u{0}name");
        assert!(parse(control_name).is_err());

        let mut approval_outside = base.clone();
        approval_outside["tools"] = serde_json::json!(["rag_search"]);
        approval_outside["require_approval"] = serde_json::json!(["deck_build"]);
        assert!(parse(approval_outside).is_err());

        let mut too_many = base.clone();
        too_many["tools"] = serde_json::json!(
            (0..=MAX_BOT_CONFIG_ITEMS)
                .map(|i| format!("tool{i}"))
                .collect::<Vec<_>>()
        );
        assert!(parse(too_many).is_err());

        let mut negative = base.clone();
        negative["memory_count"] = serde_json::json!(-1);
        assert!(parse(negative).is_err());
    }

    #[test]
    fn bot_config_update_validates_and_serializes_only_present_fields() {
        let update = BotConfigUpdate {
            tools: Some(vec!["rag_search".into(), "xlsx_analyze".into()]),
            skills: None,
            require_approval: Some(vec!["xlsx_analyze".into()]),
        };
        assert!(validate_bot_config_update(&update).is_ok());
        assert_eq!(
            serde_json::to_value(&update).unwrap(),
            serde_json::json!({
                "tools": ["rag_search", "xlsx_analyze"],
                "require_approval": ["xlsx_analyze"]
            })
        );

        // An empty update is valid and serializes to an empty object.
        let empty = BotConfigUpdate::default();
        assert!(validate_bot_config_update(&empty).is_ok());
        assert_eq!(serde_json::to_value(&empty).unwrap(), serde_json::json!({}));

        // An edit keeps server-owned tools the bot already has (delegate on
        // the orchestrator, a switched-off connector's tool); the server
        // decides role and registry.
        let kept = BotConfigUpdate {
            tools: Some(vec!["delegate".into(), "tavily_search".into()]),
            ..BotConfigUpdate::default()
        };
        assert!(validate_bot_config_update(&kept).is_ok());

        let bad_shape = BotConfigUpdate {
            tools: Some(vec!["../secret".into()]),
            ..BotConfigUpdate::default()
        };
        assert!(validate_bot_config_update(&bad_shape).is_err());

        let duplicate = BotConfigUpdate {
            skills: Some(vec!["ask".into(), "ask".into()]),
            ..BotConfigUpdate::default()
        };
        assert!(validate_bot_config_update(&duplicate).is_err());

        let too_many = BotConfigUpdate {
            skills: Some(
                (0..=MAX_BOT_CONFIG_ITEMS)
                    .map(|i| format!("skill-{i}"))
                    .collect(),
            ),
            ..BotConfigUpdate::default()
        };
        assert!(validate_bot_config_update(&too_many).is_err());

        let bad_skill = BotConfigUpdate {
            skills: Some(vec!["Not A Skill".into()]),
            ..BotConfigUpdate::default()
        };
        assert!(validate_bot_config_update(&bad_skill).is_err());

        // Approval tools must be a subset of the tools sent in the same update.
        let outside = BotConfigUpdate {
            tools: Some(vec!["rag_search".into()]),
            require_approval: Some(vec!["deck_build".into()]),
            ..BotConfigUpdate::default()
        };
        assert!(validate_bot_config_update(&outside).is_err());
    }

    #[test]
    fn server_health_reads_the_server_shape_and_tolerates_missing_parts() {
        let status: ServerHealth = serde_json::from_str(
            r#"{"ok":true,"version":"0.21.0","uptime_secs":90,
                "process":{"memory_bytes":1000,"cpu_percent":1.5},
                "host":{"memory_total_bytes":8000,"memory_used_bytes":4000,"cpu_percent":10.0,"cpu_cores":4},
                "disk":{"total_bytes":100,"used_bytes":40,"free_bytes":60},
                "storage":{"total_bytes":7,"total_files":2,"truncated":false,
                  "categories":[{"id":"database","label":"Database","bytes":5,"files":1}]},
                "users":[{"id":"u1","display_name":"Ana","email":"a@x.example","role":"admin",
                  "status":"active","conversations":1,"messages":2,"documents":3,"memories":4,
                  "artifacts":5,"file_bytes":6}]}"#,
        )
        .unwrap();
        assert_eq!(status.version, "0.21.0");
        assert_eq!(status.host.cpu_cores, 4);
        assert_eq!(status.disk.as_ref().unwrap().free_bytes, 60);
        assert_eq!(status.storage.categories[0].id, "database");
        assert_eq!(status.users[0].file_bytes, 6);
        let sparse: ServerHealth = serde_json::from_str("{}").unwrap();
        assert!(sparse.disk.is_none() && sparse.users.is_empty());
    }

    #[test]
    fn usage_report_reads_the_server_shape_and_rejects_bad_rows() {
        let report: UsageReport = serde_json::from_str(
            r#"{
                "totals":{"calls":10,"prompt_tokens":1000,"completion_tokens":500,"total_tokens":1500},
                "per_day":[{"day":"2026-10-30","prompt_tokens":600,"completion_tokens":300,
                            "total_tokens":900,"calls":6}],
                "per_bot":[{"bot":"analyst","prompt_tokens":400,"completion_tokens":200,
                            "total_tokens":600,"calls":4}]
            }"#,
        )
        .unwrap();
        assert_eq!(report.totals.calls, 10);
        assert_eq!(report.totals.total_tokens, 1500);
        assert_eq!(report.per_day[0].day.as_deref(), Some("2026-10-30"));
        assert_eq!(report.per_bot[0].bot.as_deref(), Some("analyst"));
        assert!(check_usage_report(report).is_ok());

        // Missing optional sections default to empty.
        let totals_only: UsageReport = serde_json::from_str(
            r#"{"totals":{"calls":1,"prompt_tokens":2,"completion_tokens":3,"total_tokens":5}}"#,
        )
        .unwrap();
        assert!(totals_only.per_day.is_empty());
        assert!(check_usage_report(totals_only).is_ok());

        let negative = serde_json::json!({
            "totals":{"calls":-1,"prompt_tokens":0,"completion_tokens":0,"total_tokens":0}
        });
        assert!(
            check_usage_report(serde_json::from_value::<UsageReport>(negative).unwrap()).is_err()
        );

        let bad_day = serde_json::json!({
            "totals":{"calls":0,"prompt_tokens":0,"completion_tokens":0,"total_tokens":0},
            "per_day":[{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2,"calls":1}]
        });
        assert!(
            check_usage_report(serde_json::from_value::<UsageReport>(bad_day).unwrap()).is_err()
        );

        let bad_bot = serde_json::json!({
            "totals":{"calls":0,"prompt_tokens":0,"completion_tokens":0,"total_tokens":0},
            "per_bot":[{"bot":"../analyst","prompt_tokens":1,"completion_tokens":1,"total_tokens":2,"calls":1}]
        });
        assert!(
            check_usage_report(serde_json::from_value::<UsageReport>(bad_bot).unwrap()).is_err()
        );
    }

    #[test]
    fn connectors_normalizes_empty_strings_and_succeeds() {
        let raw = r#"{
            "connectors": [{
                "id": "agentmail",
                "kind": "agentmail",
                "enabled": true,
                "redirect_uri": "",
                "api_base": "   ",
                "default_inbox_id": "",
                "secrets": {}
            }]
        }"#;
        let envelope: ConnectorsEnvelope = serde_json::from_str(raw).unwrap();
        let validated = ApiClient::normalize_and_validate_connectors(envelope)
            .expect("validation should succeed when optional fields are empty strings");
        assert_eq!(validated.len(), 1);
        assert_eq!(validated[0].id, "agentmail");
        assert_eq!(validated[0].default_inbox_id, None);
        assert_eq!(validated[0].redirect_uri, None);
        assert_eq!(validated[0].api_base, None);
    }

    /// 0.13.0 regression: the server labelled the per-user OneDrive secret
    /// "user credential" and the space rejected the whole connector list.
    #[test]
    fn connectors_accept_display_only_secret_labels() {
        let raw = r#"{
            "connectors": [{
                "id": "onedrive",
                "kind": "oauth",
                "enabled": true,
                "connected": true,
                "group": "Productivity",
                "redirect_uri": "https://bot.example.example/v1/connectors/onedrive/callback",
                "secrets": {"refresh_token": {"name": "user credential", "configured": true}}
            }]
        }"#;
        let envelope: ConnectorsEnvelope = serde_json::from_str(raw).unwrap();
        let validated = ApiClient::normalize_and_validate_connectors(envelope)
            .expect("a display label with a space is not a protocol error");
        assert_eq!(validated[0].id, "onedrive");
        assert_eq!(validated[0].connected, Some(true));

        let bad = r#"{"connectors": [{"id": "x", "kind": "oauth",
            "secrets": {"k": {"name": "line\nbreak", "configured": false}}}]}"#;
        let envelope: ConnectorsEnvelope = serde_json::from_str(bad).unwrap();
        assert!(ApiClient::normalize_and_validate_connectors(envelope).is_err());
    }

    #[test]
    fn onedrive_consent_address_must_be_plain_https() {
        assert!(panel::check_consent_url("https://login.example.test/authorize?x=1").is_ok());
        for bad in [
            "http://login.example.test/",
            "javascript:alert(1)",
            "not a url",
            "file:///c:/x",
        ] {
            assert!(panel::check_consent_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sign_in_inputs_stay_on_the_documented_shapes() {
        assert!(valid_auth_provider_id("microsoft"));
        assert!(valid_auth_provider_id("okta-sso"));
        assert!(!valid_auth_provider_id("Microsoft"));
        assert!(!valid_auth_provider_id(""));
        assert!(!valid_auth_provider_id("a/b"));
        assert!(!valid_auth_provider_id(&"a".repeat(33)));

        assert!(valid_handoff_return_to("http://127.0.0.1:51121/auth-done"));
        assert!(valid_handoff_return_to("http://127.0.0.1:1024/auth-done"));
        for raw in [
            "http://127.0.0.1:1023/auth-done",
            "http://127.0.0.1/auth-done",
            "http://localhost:51121/auth-done",
            "https://127.0.0.1:51121/auth-done",
            "http://127.0.0.1:51121/oauth-callback",
            "http://127.0.0.1:51121/auth-done?x=1",
            "http://127.0.0.1:51121/auth-done#x",
            "http://user@127.0.0.1:51121/auth-done",
            "serabot://auth",
            "",
        ] {
            assert!(!valid_handoff_return_to(raw), "{raw}");
        }
    }

    #[test]
    fn auth_users_are_bounded_and_labelled() {
        let named = AuthUser {
            id: "u1".into(),
            email: "a@example.test".into(),
            display_name: " Ada ".into(),
            role: "member".into(),
            session_expires_at: None,
        };
        assert_eq!(named.label(), "Ada");
        let mut unnamed = named.clone();
        unnamed.display_name = " ".into();
        assert_eq!(unnamed.label(), "a@example.test");
        unnamed.email.clear();
        assert_eq!(unnamed.label(), "Signed in");
        assert!(check_auth_user(named.clone()).is_ok());
        let mut control = named.clone();
        control.display_name = "a\u{0}b".into();
        assert!(check_auth_user(control).is_err());
        let mut long = named;
        long.email = "a".repeat(257);
        assert!(check_auth_user(long).is_err());
    }
    #[test]
    fn login_urls_must_be_plain_https_pages() {
        assert!(check_login_url("https://login.microsoftonline.com/authorize?x=1").is_ok());
        for raw in [
            "http://login.example/authorize",
            "javascript:alert(1)",
            "https://user:password@login.example/authorize",
            "not a url",
            "",
        ] {
            assert!(check_login_url(raw).is_err(), "{raw}");
        }
        assert!(check_login_url(&format!("https://login.example/{}", "a".repeat(8_200))).is_err());
    }

    #[test]
    fn telegram_shapes_are_bounded_and_display_the_link_command() {
        let status: TelegramStatus = serde_json::from_str(
            r#"{"enabled":true,"linked":true,"telegram_user_id":40,"telegram_chat_id":30,"linked_at":"2026-11-01T10:00:00Z"}"#,
        )
        .unwrap();
        assert!(check_telegram_status(status.clone()).is_ok());
        assert_eq!(status.chat_label().as_deref(), Some("chat 30"));

        let mut unlinked = status.clone();
        unlinked.linked = false;
        unlinked.telegram_user_id = None;
        unlinked.telegram_chat_id = None;
        unlinked.linked_at = None;
        assert!(check_telegram_status(unlinked.clone()).is_ok());
        assert!(unlinked.chat_label().is_none());

        let mut bad_chat = status.clone();
        bad_chat.telegram_chat_id = Some(0);
        assert!(check_telegram_status(bad_chat).is_err());
        let mut bad_stamp = status;
        bad_stamp.linked_at = Some("bad\nstamp".into());
        assert!(check_telegram_status(bad_stamp).is_err());

        let link: TelegramLink = serde_json::from_str(
            r#"{"code":"0123456789abcdef","expires_at":"2026-11-01T10:10:00Z","instructions":"Send /start <code> to the bot."}"#,
        )
        .unwrap();
        assert!(check_telegram_link(link.clone()).is_ok());
        assert_eq!(link.command(), "/start 0123456789abcdef");

        let mut bad_code = link.clone();
        bad_code.code = "has space".into();
        assert!(check_telegram_link(bad_code).is_err());
        let mut empty_code = link;
        empty_code.code.clear();
        assert!(check_telegram_link(empty_code).is_err());
    }

    /// Answers one connection on a loopback port with `response`.
    fn serve_once(response: Vec<u8>) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(&response);
            }
        });
        port
    }

    fn client_for(port: u16) -> ApiClient {
        let endpoint = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        ApiClient::new(endpoint, SecretString::new("t".repeat(40))).unwrap()
    }

    #[test]
    fn a_preview_download_is_refused_above_its_cap() {
        let hash = "a".repeat(64);
        // The server declares 1000 bytes: refused before the body is read.
        let declared = client_for(serve_once(
            b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n".to_vec(),
        ));
        assert!(matches!(
            declared.artifact_capped(&hash, 100),
            Err(ApiError::TooLarge)
        ));
        // No declared length: the read stops past the cap and is refused.
        let mut undeclared = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        undeclared.extend(std::iter::repeat_n(b'x', 200));
        assert!(matches!(
            client_for(serve_once(undeclared)).artifact_capped(&hash, 100),
            Err(ApiError::TooLarge)
        ));
    }

    #[test]
    fn a_preview_download_within_its_cap_returns_the_file() {
        let hash = "b".repeat(64);
        let response = b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"clip.mp4\"\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec();
        let (filename, bytes) = client_for(serve_once(response))
            .artifact_capped(&hash, 100)
            .unwrap();
        assert_eq!(filename, "clip.mp4");
        assert_eq!(bytes, b"hello");
    }

    #[test]
    fn test_connector_and_update_task_and_workflow_plumbing_validate_and_parse() {
        let test_resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 43\r\nConnection: close\r\n\r\n{\"id\":\"google\",\"ok\":true,\"message\":\"Ready\"}".to_vec();
        let res = client_for(serve_once(test_resp))
            .test_connector("google")
            .unwrap();
        assert!(res.ok);
        assert_eq!(res.id, "google");
        assert_eq!(res.message, "Ready");
        assert!(matches!(
            client_for(serve_once(vec![])).test_connector("../bad"),
            Err(ApiError::Validation(_))
        ));

        let task_json = r#"{"task":{"id":"t1","title":"Updated","notes":"Some notes","status":"doing","due":"2026-11-20","position":0,"remote_provider":null,"remote_id":null,"created_at":"2026-11-15T00:00:00Z","updated_at":"2026-11-15T00:00:00Z"}}"#;
        let task_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            task_json.len(),
            task_json
        )
        .into_bytes();
        let updated = client_for(serve_once(task_resp))
            .update_task(
                "t1",
                &TaskUpdate {
                    title: Some("  Updated  ".into()),
                    notes: Some("Some notes".into()),
                    status: Some("doing".into()),
                    due: Some(Some("2026-11-20".into())),
                },
            )
            .unwrap();
        assert_eq!(updated.id, "t1");
        assert_eq!(updated.title, "Updated");
        assert_eq!(updated.status, "doing");

        assert!(matches!(
            client_for(serve_once(vec![])).update_task(
                "t1",
                &TaskUpdate {
                    title: Some("   ".into()),
                    ..Default::default()
                }
            ),
            Err(ApiError::Validation(_))
        ));
        assert!(matches!(
            client_for(serve_once(vec![])).update_task(
                "t1",
                &TaskUpdate {
                    status: Some("invalid".into()),
                    ..Default::default()
                }
            ),
            Err(ApiError::Validation(_))
        ));

        let routine_resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_vec();
        let routine_val = client_for(serve_once(routine_resp))
            .put_routine_details(
                "morning_brief",
                Some(true),
                Some("08:30"),
                Some("UTC"),
                Some("Morning Brief"),
                Some("Summarize inbox"),
            )
            .unwrap();
        assert_eq!(routine_val["ok"], true);
        assert!(matches!(
            client_for(serve_once(vec![])).put_routine_details(
                "morning_brief",
                None,
                Some("99:99"),
                None,
                None,
                None
            ),
            Err(ApiError::Validation(_))
        ));

        let wf_resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_vec();
        let items = vec![("Step 1".to_owned(), true), ("Step 2".to_owned(), false)];
        let wf_val = client_for(serve_once(wf_resp))
            .put_active_workflow("conv-1", Some("Ship v0.45"), Some(&items))
            .unwrap();
        assert_eq!(wf_val["ok"], true);
        assert!(matches!(
            client_for(serve_once(vec![])).put_active_workflow("   ", Some("Goal"), None),
            Err(ApiError::Validation(_))
        ));
    }

    #[test]
    fn task_sync_run_payload_is_an_empty_json_object() {
        assert_eq!(ApiClient::task_sync_run_payload(), serde_json::json!({}));
    }

    fn history_row(id: &str, name: Option<&str>, bot: Option<&str>) -> Message {
        Message {
            id: id.into(),
            role: Role::Assistant,
            content: "synthetic".into(),
            created_at: "2026-10-29T10:00:00.000Z".into(),
            name: name.map(str::to_owned),
            bot: bot.map(str::to_owned),
            attachments: Vec::new(),
            limit_reached: false,
            turn_id: None,
        }
    }

    #[test]
    fn a_bad_speaker_label_drops_the_label_not_the_transcript() {
        let mut rows = vec![
            history_row("m1", Some("analyst"), Some("analyst")),
            history_row("m2", Some("Bad Name!"), Some("../etc")),
        ];
        sanitize_history_messages(&mut rows);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name.as_deref(), Some("analyst"));
        assert_eq!(rows[1].name, None);
        assert_eq!(rows[1].bot, None);
        assert_eq!(rows[1].content, "synthetic");
    }

    #[test]
    fn an_overlong_page_keeps_its_newest_rows() {
        let mut rows: Vec<Message> = (0..105)
            .map(|n| history_row(&format!("m{n}"), None, None))
            .collect();
        sanitize_history_messages(&mut rows);
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[0].id, "m5");
        assert_eq!(rows[99].id, "m104");
    }
}

#[cfg(test)]
mod rejection_message_tests {
    use super::rejection_message;

    #[test]
    fn a_field_message_is_shown_and_unsafe_bodies_are_not() {
        assert_eq!(
            rejection_message(
                br#"{"error":"due must be an RFC 3339 timestamp or date","code":"validation"}"#
            )
            .as_deref(),
            Some("due must be an RFC 3339 timestamp or date")
        );
        // Not JSON, no error sentence, empty, or with a control character.
        assert!(rejection_message(b"<html>422</html>").is_none());
        assert!(rejection_message(br#"{"code":"validation"}"#).is_none());
        assert!(rejection_message(br#"{"error":""}"#).is_none());
        assert!(rejection_message(br#"{"error":"bad\nvalue"}"#).is_none());
    }
}

#[cfg(test)]
mod mail_and_search_tests {
    use super::*;
    use secrecy::SecretString;
    use std::io::{Read, Write};

    fn serve_once(response: Vec<u8>) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(&response);
            }
        });
        port
    }

    fn client_for(port: u16) -> ApiClient {
        let endpoint = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        ApiClient::new(endpoint, SecretString::new("t".repeat(40))).unwrap()
    }

    #[test]
    fn mail_probe_outcome_parses_ok_and_error_objects() {
        let ok_json = r#"{
            "connected": true,
            "smtp_host": "smtp.hostinger.com",
            "imap_host": "imap.hostinger.com",
            "username": "user@example.test",
            "smtp_test": "ok",
            "imap_test": {"error": "authentication failed"}
        }"#;
        let parsed: MailConnectResponse = serde_json::from_str(ok_json).unwrap();
        assert!(parsed.connected);
        assert_eq!(parsed.smtp_test, MailProbeOutcome::Ok);
        assert_eq!(
            parsed.imap_test,
            MailProbeOutcome::Error("authentication failed".into())
        );
    }

    #[test]
    fn mail_validation_refuses_plain_remote_hosts() {
        let mut req = MailConnectRequest {
            account: None,
            smtp_host: "smtp.hostinger.com".into(),
            smtp_port: 587,
            smtp_security: MailSecurity::None,
            username: "me@example.test".into(),
            password: "secret".into(),
            imap_host: "imap.hostinger.com".into(),
            imap_port: 993,
            imap_security: MailSecurity::Ssl,
            from: None,
            from_name: None,
            reply_to: None,
            signature: None,
        };
        assert!(matches!(
            validate_mail_connect(&req),
            Err(ApiError::Validation(_))
        ));
        req.smtp_security = MailSecurity::StartTls;
        assert!(validate_mail_connect(&req).is_ok());

        req.password.clear();
        assert!(matches!(
            validate_mail_connect(&req),
            Err(ApiError::Validation(_))
        ));
        assert!(matches!(
            validate_mail_connect_with_mode(&req, false),
            Err(ApiError::Validation(_))
        ));
        assert!(validate_mail_connect_with_mode(&req, true).is_ok());
    }

    #[test]
    fn mail_account_status_deserializes_full_metadata_with_defaults() {
        let full: MailAccountStatus = serde_json::from_str(
            r#"{
                "account": "work",
                "username": "work@example.test",
                "smtp_host": "smtp.example.test",
                "smtp_port": 465,
                "smtp_security": "ssl",
                "imap_host": "imap.example.test",
                "imap_port": 993,
                "imap_security": "ssl",
                "from": "Work <work@example.test>",
                "signature": "Best"
            }"#,
        )
        .unwrap();
        assert_eq!(full.account, "work");
        assert_eq!(full.smtp_port, Some(465));
        assert_eq!(full.smtp_security, Some(MailSecurity::Ssl));
        assert_eq!(full.imap_port, Some(993));
        assert_eq!(full.imap_security, Some(MailSecurity::Ssl));
        assert_eq!(full.from.as_deref(), Some("Work <work@example.test>"));

        let legacy: MailAccountStatus =
            serde_json::from_str(r#"{"account":"","username":"me@example.test"}"#).unwrap();
        assert_eq!(legacy.smtp_port, None);
        assert_eq!(legacy.smtp_security, None);
        assert_eq!(legacy.imap_port, None);
        assert_eq!(legacy.imap_security, None);
        assert_eq!(legacy.from, None);
    }

    #[test]
    fn conversation_search_parses_hits_and_ignores_404() {
        let json = r#"{"hits":[{"conversation_id":"dir:main","bot":"main","title":"Main chat","role":"assistant","snippet":"Found **invoice** #42","created_at":"2026-11-20T10:00:00Z"}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json.len(),
            json
        )
        .into_bytes();
        let hits = client_for(serve_once(resp))
            .search_conversations("invoice", Some("main"), 15)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].conversation_id, "dir:main");
        assert_eq!(hits[0].snippet, "Found **invoice** #42");

        let not_found =
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec();
        let older = client_for(serve_once(not_found))
            .search_conversations("invoice", Some("main"), 15)
            .unwrap();
        assert!(older.is_empty());
    }

    #[test]
    fn needs_review_round_trips_from_the_server_and_is_not_terminal() {
        // The server writes `needs_review` for an uncertain failure; the
        // desktop must parse it instead of failing the whole task payload,
        // and must never treat it as finished or retryable.
        let task: Task = serde_json::from_str(
            r#"{"id":"t1","kind":"turn","bot":"main","status":"needs_review"}"#,
        )
        .unwrap();
        assert_eq!(task.status, TaskStatus::NeedsReview);
        assert_eq!(task.status.label(), "Needs review");
        assert!(!task.status.terminal());
    }

    #[test]
    fn mail_search_parses_messages_list() {
        let json = r#"{"messages":[{"uid":42,"subject":"Invoice","from":"alice@example.test","to":"bob@example.test","date":"2026-11-24","flags":["\\Seen","\\Flagged"],"body":"Hi","attachments":[]}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json.len(),
            json
        )
        .into_bytes();
        let msgs = client_for(serve_once(resp))
            .mail_search(Some("work"), "INBOX", "Invoice", 25)
            .unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].uid, 42);
        assert_eq!(msgs[0].subject, "Invoice");
        assert_eq!(msgs[0].to, "bob@example.test");
        assert_eq!(msgs[0].flags, vec!["\\Seen", "\\Flagged"]);
    }

    #[test]
    fn mail_message_unwraps_wrapped_message_object() {
        let json = r#"{"message":{"uid":7,"subject":"Hello","from":"a@b.test","date":"2026-11-24","flags":[],"body":"Body","attachments":[{"name":"doc.pdf","content_type":"application/pdf","size":123}]}}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json.len(),
            json
        )
        .into_bytes();
        let msg = client_for(serve_once(resp))
            .mail_message(None, "INBOX", 7)
            .unwrap();
        assert_eq!(msg.uid, 7);
        assert_eq!(msg.attachments.len(), 1);
        assert_eq!(msg.attachments[0].name, "doc.pdf");
    }

    #[test]
    fn mail_flag_move_delete_and_send_requests_succeed_and_validate() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_vec();
        client_for(serve_once(ok.clone()))
            .mail_flag(None, "INBOX", 10, Some(true), Some(false))
            .unwrap();
        client_for(serve_once(ok.clone()))
            .mail_move(Some("work"), "INBOX", 10, "Archive")
            .unwrap();
        client_for(serve_once(ok.clone()))
            .mail_delete(None, "Trash", 10)
            .unwrap();
        client_for(serve_once(ok))
            .mail_send(
                None,
                &["alice@example.test".into()],
                &[],
                &[],
                "Subj",
                "Body",
                Some("<p>Body</p>".into()),
                &["abc123".into()],
            )
            .unwrap();

        // Validation checks
        let dummy = client_for(1);
        assert!(matches!(
            dummy.mail_move(None, "INBOX", 1, "   "),
            Err(ApiError::Validation(_))
        ));
        assert!(matches!(
            dummy.mail_send(None, &[], &[], &[], "Subj", "Body", None, &[]),
            Err(ApiError::Validation(_))
        ));

        // Request DTO serialization
        let flag_json = serde_json::to_value(MailFlagRequest {
            folder: "INBOX".into(),
            seen: Some(true),
            flagged: None,
        })
        .unwrap();
        assert_eq!(
            flag_json,
            serde_json::json!({"folder": "INBOX", "seen": true})
        );

        let send_json = serde_json::to_value(MailSendRequest {
            account: None,
            to: vec!["a@b.test".into()],
            cc: vec![],
            bcc: vec![],
            subject: "Hi".into(),
            body: "Test".into(),
            body_html: None,
            artifact_hashes: vec![],
        })
        .unwrap();
        assert_eq!(
            send_json,
            serde_json::json!({"to": ["a@b.test"], "subject": "Hi", "body": "Test"})
        );
    }

    #[test]
    fn mail_attachment_bytes_and_save_to_library_parse_responses() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec();
        let bytes = client_for(serve_once(raw))
            .mail_attachment_bytes(None, "INBOX", 9, 0)
            .unwrap();
        assert_eq!(bytes, b"hello");

        let lib_json = r#"{"item":{"id":"h1","filename":"a.txt"}}"#;
        let lib_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            lib_json.len(),
            lib_json
        )
        .into_bytes();
        let val = client_for(serve_once(lib_resp))
            .mail_save_attachment_to_library(Some("work"), "INBOX", 9, 0)
            .unwrap();
        assert_eq!(val["item"]["filename"], "a.txt");
    }

    #[test]
    fn mail_html_signature_and_scheduled_endpoints_parse_and_validate() {
        let msg_json = r#"{"message":{"uid":8,"subject":"HTML","from":"a@b.test","date":"2026-11-25","flags":[],"body":"Plain","body_html":"<p>HTML</p>","has_remote_images":true,"attachments":[]}}"#;
        let msg_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            msg_json.len(),
            msg_json
        )
        .into_bytes();
        let detail = client_for(serve_once(msg_resp))
            .mail_message_with_options(None, "INBOX", 8, true)
            .unwrap();
        assert_eq!(detail.body_html.as_deref(), Some("<p>HTML</p>"));
        assert!(detail.has_remote_images);

        let status_json = r#"{"connected":true,"accounts":[{"account":"","username":"me@b.test","signature":"Me","signature_html":"<b>Me</b>","signature_logo_hash":"abc"}]}"#;
        let status: MailStatus = serde_json::from_str(status_json).unwrap();
        assert_eq!(
            status.accounts[0].signature_html.as_deref(),
            Some("<b>Me</b>")
        );
        assert_eq!(
            status.accounts[0].signature_logo_hash.as_deref(),
            Some("abc")
        );

        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}".to_vec();
        client_for(serve_once(ok.clone()))
            .mail_update_signature(
                Some("work"),
                Some("Sig".into()),
                Some("<p>Sig</p>".into()),
                Some("hash123".into()),
            )
            .unwrap();
        client_for(serve_once(ok.clone()))
            .mail_reschedule("sched-1", 1_750_000_000)
            .unwrap();
        client_for(serve_once(ok))
            .mail_cancel_scheduled("sched-1")
            .unwrap();

        let sched_item_json = r#"{"item":{"id":"sched-1","account_label":"work","to":["a@b.test"],"cc":[],"bcc":[],"subject":"Later","body":"Hi","body_html":"<p>Hi</p>","send_at":1750000000,"status":"pending","created_at":1749990000}}"#;
        let sched_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sched_item_json.len(),
            sched_item_json
        )
        .into_bytes();
        let created = client_for(serve_once(sched_resp))
            .mail_schedule(
                Some("work"),
                &["a@b.test".into()],
                &[],
                &[],
                "Later",
                "Hi",
                Some("<p>Hi</p>".into()),
                1_750_000_000,
                &["hash-1".into()],
            )
            .unwrap();
        assert_eq!(created.id, "sched-1");
        assert_eq!(created.status, "pending");
        assert_eq!(created.send_at, 1_750_000_000);

        let list_json = r#"{"items":[{"id":42,"to":["a@b.test"],"subject":"Later","body":"Hi","send_at":1750000000,"status":"pending","created_at":1749990000}]}"#;
        let list_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            list_json.len(),
            list_json
        )
        .into_bytes();
        let list = client_for(serve_once(list_resp))
            .mail_list_scheduled(None)
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "42");

        let dummy = client_for(1);
        assert!(matches!(
            dummy.mail_reschedule("", 1_750_000_000),
            Err(ApiError::Validation(_))
        ));
        assert!(matches!(
            dummy.mail_cancel_scheduled("  "),
            Err(ApiError::Validation(_))
        ));
    }
}

#[cfg(test)]
mod mail_workspace_tests {
    use super::*;
    use secrecy::SecretString;
    use std::io::{Read, Write};

    fn serve_once(response: Vec<u8>) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(&response);
            }
        });
        port
    }

    fn client_for(port: u16) -> ApiClient {
        let endpoint = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        ApiClient::new(endpoint, SecretString::new("t".repeat(40))).unwrap()
    }

    fn json_response(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
    }

    #[test]
    fn list_rows_carry_thread_snippet_and_unsubscribe_fields() {
        let body = r#"{"messages":[{"uid":2,"subject":"Re: Plan","from":"Bob <bob@x.test>","to":"me@x.test","cc":"c@x.test","date":"Mon, 23 Nov 2026 10:00:00 +0000","flags":["Seen"],"body":"Sounds good.","snippet":"Sounds good.","has_attachments":true,"message_id":"<b@x>","in_reply_to":"<a@x>","references":["<a@x>"],"thread_key":"t-1","unsubscribe":{"mailto":"u@news.test?subject=unsubscribe","url":"https://news.test/u","one_click":true}}]}"#;
        let rows = client_for(serve_once(json_response(body)))
            .mail_messages(None, "INBOX", 20)
            .unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.thread_key, "t-1");
        assert_eq!(row.snippet, "Sounds good.");
        assert_eq!(row.in_reply_to, "<a@x>");
        assert_eq!(row.references, vec!["<a@x>".to_owned()]);
        assert!(row.has_attachments);
        let unsub = row.unsubscribe.as_ref().unwrap();
        assert_eq!(
            unsub.mailto.as_deref(),
            Some("u@news.test?subject=unsubscribe")
        );
        assert_eq!(unsub.url.as_deref(), Some("https://news.test/u"));
        assert!(unsub.one_click);

        // Older servers omit every new field.
        let old = r#"{"messages":[{"uid":1,"subject":"Old","from":"a@x.test"}]}"#;
        let rows = client_for(serve_once(json_response(old)))
            .mail_messages(None, "INBOX", 20)
            .unwrap();
        assert!(rows[0].thread_key.is_empty());
        assert!(rows[0].unsubscribe.is_none());
    }

    #[test]
    fn snooze_contacts_and_saved_searches_parse() {
        let snoozed = client_for(serve_once(json_response(
            r#"{"item":{"id":"s1","account_label":"","folder":"INBOX","uid":3,"subject":"Lunch","from_addr":"c@x.test","wake_at":1795700000,"created_at":1795600000}}"#,
        )))
        .mail_snooze(None, "INBOX", 3, 1_795_700_000, "Lunch", "c@x.test")
        .unwrap();
        assert_eq!(snoozed.uid, 3);
        assert_eq!(snoozed.wake_at, 1_795_700_000);
        assert!(
            client_for(1)
                .mail_snooze(None, "INBOX", 3, 0, "x", "y")
                .is_err()
        );

        let ok = json_response(r#"{"removed":true}"#);
        client_for(serve_once(ok))
            .mail_unsnooze(Some("work"), "INBOX", 3)
            .unwrap();

        let listed = client_for(serve_once(json_response(
            r#"{"items":[{"id":"s1","account_label":"","folder":"INBOX","uid":3,"subject":"Lunch","from_addr":"c@x.test","wake_at":1795700000,"created_at":1795600000}]}"#,
        )))
        .mail_list_snoozed(None)
        .unwrap();
        assert_eq!(listed.len(), 1);

        let contacts = client_for(serve_once(json_response(
            r#"{"items":[{"email":"anna@x.test","name":"Anna","uses":2,"last_used":5}]}"#,
        )))
        .mail_contacts("an", 8)
        .unwrap();
        assert_eq!(contacts[0].email, "anna@x.test");
        assert_eq!(contacts[0].uses, 2);

        let created = client_for(serve_once(json_response(
            r#"{"item":{"id":"q1","name":"From Anna","query":"from:anna","created_at":9}}"#,
        )))
        .mail_create_saved_search("From Anna", "from:anna")
        .unwrap();
        assert_eq!(created.id, "q1");
        assert!(client_for(1).mail_create_saved_search(" ", "x").is_err());
        assert!(client_for(1).mail_delete_saved_search(" ").is_err());
        let list = client_for(serve_once(json_response(
            r#"{"items":[{"id":"q1","name":"From Anna","query":"from:anna","created_at":9}]}"#,
        )))
        .mail_saved_searches()
        .unwrap();
        assert_eq!(list[0].query, "from:anna");
        client_for(serve_once(json_response(r#"{"deleted":true}"#)))
            .mail_delete_saved_search("q1")
            .unwrap();
    }

    #[test]
    fn unread_count_is_read_from_the_reply() {
        let n = client_for(serve_once(json_response(r#"{"unread":7}"#)))
            .mail_unread(Some("work"), "INBOX")
            .unwrap();
        assert_eq!(n, 7);
        let none = client_for(serve_once(json_response(r#"{}"#)))
            .mail_unread(None, "INBOX")
            .unwrap();
        assert_eq!(none, 0);
    }

    #[test]
    fn drafts_unsubscribe_and_undo_send_round_trip() {
        let saved = client_for(serve_once(json_response(
            r#"{"folder":"INBOX.Drafts","uid":99}"#,
        )))
        .mail_save_draft(&MailDraftRequest {
            account: None,
            folder: None,
            replace_uid: Some(5),
            to: vec!["b@x.test".into()],
            cc: vec![],
            subject: "Draft".into(),
            body: "Hi".into(),
            body_html: None,
        })
        .unwrap();
        assert_eq!(saved.folder, "INBOX.Drafts");
        assert_eq!(saved.uid, Some(99));

        client_for(serve_once(json_response(r#"{"sent":true}"#)))
            .mail_unsubscribe(None, "u@news.test?subject=unsubscribe")
            .unwrap();
        assert!(client_for(1).mail_unsubscribe(None, "  ").is_err());

        let held = client_for(serve_once(json_response(
            r#"{"item":{"id":"u1","to":["b@x.test"],"cc":[],"bcc":[],"subject":"Hi","body":"b","send_at":1795600010,"status":"pending","created_at":1795600000}}"#,
        )))
        .mail_send_with_undo(
            None,
            &["b@x.test".into()],
            &[],
            &[],
            "Hi",
            "b",
            None,
            1_795_600_010,
            &["hash-1".into()],
        )
        .unwrap();
        assert_eq!(held.id, "u1");
        assert!(
            client_for(1)
                .mail_send_with_undo(None, &[], &[], &[], "s", "b", None, 5, &[])
                .is_err()
        );
    }

    #[test]
    fn browser_social_status_and_open_round_trip() {
        let status_body = r#"{
            "profile_id": "social",
            "profile_exists": true,
            "active": true,
            "session_id": "social",
            "controller": "user",
            "url": "https://www.linkedin.com/login",
            "assigned_bots": ["marketer"],
            "platforms": [
                {"id": "linkedin", "name": "LinkedIn", "login_url": "https://www.linkedin.com/login", "domain": "linkedin.com"}
            ]
        }"#;
        let status = client_for(serve_once(json_response(status_body)))
            .browser_social_status()
            .unwrap();
        assert_eq!(status.profile, "social");
        assert!(status.profile_exists);
        assert!(status.session_active);
        assert_eq!(status.session_id.as_deref(), Some("social"));
        assert_eq!(status.assigned_bots, vec!["marketer".to_owned()]);
        assert_eq!(status.platforms.len(), 1);
        assert_eq!(status.platforms[0].id, "linkedin");
        assert_eq!(status.platforms[0].url, "https://www.linkedin.com/login");
        assert_eq!(status.platforms[0].domain, "linkedin.com");
        // An older server says nothing about the sign-in; Google is not
        // offered even when listed.
        let mut listed = status.platforms.clone();
        listed.push(SocialPlatformInfo {
            id: "google".into(),
            ..Default::default()
        });
        listed.push(SocialPlatformInfo {
            id: "x".into(),
            state: Some("needs_you".into()),
            ..Default::default()
        });
        let shown = social_platforms(&listed);
        assert_eq!(
            shown.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["linkedin", "instagram", "x", "facebook"]
        );
        assert_eq!(SocialState::of(&shown[0]), SocialState::Unknown);
        assert_eq!(SocialState::of(&shown[2]), SocialState::NeedsYou);
        assert_eq!(shown[2].name, "X");

        let opened = client_for(serve_once(json_response(
            r#"{"id":"social","profile_name":"Social","active":true,"url":"https://www.linkedin.com/login"}"#,
        )))
        .browser_social_open("linkedin")
        .unwrap();
        assert_eq!(opened.get("id").and_then(|v| v.as_str()), Some("social"));
        assert!(client_for(1).browser_social_open("  ").is_err());
    }

    #[test]
    fn mail_test_round_trip() {
        let body = r#"{
            "connected": true,
            "account": "work",
            "smtp_host": "smtp.hostinger.com",
            "imap_host": "imap.hostinger.com",
            "username": "work@example.test",
            "smtp_test": "ok",
            "imap_test": {"error": "invalid credentials"}
        }"#;
        let res = client_for(serve_once(json_response(body)))
            .mail_test(Some("work"))
            .unwrap();
        assert!(res.connected);
        assert_eq!(res.account.as_deref(), Some("work"));
        assert_eq!(res.smtp_test, MailProbeOutcome::Ok);
        assert_eq!(
            res.imap_test,
            MailProbeOutcome::Error("invalid credentials".into())
        );

        let default_res = client_for(serve_once(json_response(
            r#"{"connected":true,"smtp_test":"ok","imap_test":"ok"}"#,
        )))
        .mail_test(None)
        .unwrap();
        assert_eq!(default_res.smtp_test, MailProbeOutcome::Ok);
        assert_eq!(default_res.imap_test, MailProbeOutcome::Ok);
    }
}
