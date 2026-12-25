//! SQLite/WAL persistence: users, sessions, tasks, turns, conversations,
//! approvals, events — one database behind a bounded pool.
//!
//! **User scoping is a type-level property of this module** (phase 2 of the
//! multi-user reconstruction): every method that reads or writes a
//! user-owned row takes the acting `user_id` as its first parameter and
//! filters on it in SQL. There is no unscoped variant reachable from the
//! runtime, API, or tools — cross-user access is a compile error here, not a
//! runtime check. Only a small set of maintenance helpers (task claiming,
//! lease recovery, approval expiry, routine claiming) works across users;
//! each is documented with the reason it must.
//!
//! Phase 3 adds two more user-owned tables: `bots` (keyed `(user_id, name)`,
//! with the system prompt in the row) and `user_skills` (a user's own skill
//! rows on top of the shipped catalog). Every bot and skill method below is
//! scoped exactly like the rest: the acting user's id is the first argument
//! and an unknown or foreign id is indistinguishable from a missing row.
//!
//! Phase 5 adds the per-user task quota:
//! [`Store::enqueue_task_with_quota`] counts the acting user's tasks for the
//! current UTC calendar day inside the same `BEGIN IMMEDIATE` transaction as
//! the insert. A user at the cap gets an explicit `Validation` error and no
//! row; another user's tasks never count against them. Internal continuations
//! (approval resumes, handoffs, team fan-out) use [`Store::enqueue_task`]
//! because they continue work already counted; admin-configured scheduled
//! routines use it too because they are server work, not user requests.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use r2d2::{Pool, PooledConnection};
use r2d2_sqlite::SqliteConnectionManager;
use rand::RngCore;
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::{
    Action, Approval, AuditEntry, Event, Id, LlmMessage, Role, StandingGrant, StoredMessage, Task,
    Turn, new_id, utc_now,
};
use crate::error::{Result, SeraError};
use crate::util::sha256_hex;

const MIGRATION_1: &str = include_str!("../migrations/0001_core.sql");
const MIGRATION_2: &str = include_str!("../migrations/0002_conversations.sql");
const MIGRATION_3: &str = include_str!("../migrations/0003_device_tokens.sql");
const MIGRATION_4: &str = include_str!("../migrations/0004_conversation_meta.sql");
const MIGRATION_5: &str = include_str!("../migrations/0005_conversation_teams.sql");
const MIGRATION_6: &str = include_str!("../migrations/0006_console_redesign.sql");
const MIGRATION_7: &str = include_str!("../migrations/0007_conversation_read_rowid.sql");
const MIGRATION_8: &str = include_str!("../migrations/0008_users_and_sessions.sql");
const MIGRATION_9: &str = include_str!("../migrations/0009_user_scoping.sql");
const MIGRATION_10: &str = include_str!("../migrations/0010_user_fleet.sql");
const MIGRATION_11: &str = include_str!("../migrations/0011_user_secrets.sql");
const MIGRATION_12: &str = include_str!("../migrations/0012_user_telegram.sql");
const MIGRATION_13: &str = include_str!("../migrations/0013_conversation_artifacts.sql");
const MIGRATION_14: &str = include_str!("../migrations/0014_auth_handoffs.sql");
const MIGRATION_15: &str = include_str!("../migrations/0015_vault.sql");
const MIGRATION_17: &str = include_str!("../migrations/0017_bot_profiles_onboarding.sql");
const MIGRATION_18: &str = include_str!("../migrations/0018_conversation_origin.sql");
const MIGRATION_19: &str = include_str!("../migrations/0019_browser_profiles.sql");
const MIGRATION_21: &str = include_str!("../migrations/0021_chat_plans_yolo.sql");
const MIGRATION_25: &str = include_str!("../migrations/0025_chat_attachments.sql");
const MIGRATION_26: &str = include_str!("../migrations/0026_memory_v2.sql");
const MIGRATION_27: &str = include_str!("../migrations/0027_chat_cards.sql");
const MIGRATION_28: &str = include_str!("../migrations/0028_vault_providers.sql");
const MIGRATION_29: &str = include_str!("../migrations/0029_media_jobs.sql");
const MIGRATION_30: &str = include_str!("../migrations/0030_user_turn_limits.sql");
const MIGRATION_31: &str = include_str!("../migrations/0031_media_job_finishing.sql");
const MIGRATION_32: &str = include_str!("../migrations/0032_user_tasks.sql");
const MIGRATION_33: &str = include_str!("../migrations/0033_user_sources.sql");
const MIGRATION_34: &str = include_str!("../migrations/0034_bot_chats.sql");
const MIGRATION_35: &str = include_str!("../migrations/0035_marketplace_installs.sql");
const MIGRATION_36: &str = include_str!("../migrations/0036_console_pages.sql");
const MIGRATION_37: &str = include_str!("../migrations/0037_provider_accounts.sql");
const MIGRATION_38: &str = include_str!("../migrations/0038_handoffs.sql");
const MIGRATION_39: &str = include_str!("../migrations/0039_marketplace_accounts.sql");
const MIGRATION_40: &str = include_str!("../migrations/0040_marketplace_tool_policy.sql");
const MIGRATION_41: &str = include_str!("../migrations/0041_whatsapp_link.sql");
const MIGRATION_42: &str = include_str!("../migrations/0042_memory_vectors.sql");
const MIGRATION_43: &str = include_str!("../migrations/0043_relay_settings.sql");
const MIGRATION_44: &str = include_str!("../migrations/0044_client_turns.sql");
const MIGRATION_45: &str = include_str!("../migrations/0045_alert_settings.sql");
const MIGRATION_46: &str = include_str!("../migrations/0046_costs.sql");
const MIGRATION_47: &str = include_str!("../migrations/0047_plan_prices.sql");
const MIGRATION_48: &str = include_str!("../migrations/0048_jobs.sql");
const MIGRATION_49: &str = include_str!("../migrations/0049_helpers.sql");
const MIGRATION_50: &str = include_str!("../migrations/0050_project_checks.sql");
const MIGRATION_51: &str = include_str!("../migrations/0051_scheduled_mail.sql");
const MIGRATION_52: &str = include_str!("../migrations/0052_mail_ux.sql");
const MIGRATION_53: &str = include_str!("../migrations/0053_scheduled_mail_attachments.sql");
const MIGRATION_54: &str = include_str!("../migrations/0054_pinned_messages.sql");
const MIGRATION_55: &str = include_str!("../migrations/0055_fts_and_productivity.sql");
const MIGRATION_56: &str = include_str!("../migrations/0056_memory_scope_and_workspace.sql");
const MIGRATION_57: &str = include_str!("../migrations/0057_invite_management.sql");
const MIGRATION_58: &str = include_str!("../migrations/0058_custom_tools_and_mcp.sql");
const MIGRATION_59: &str =
    include_str!("../migrations/0059_boundaries_learning_and_routine_guard.sql");
const MIGRATION_60: &str = include_str!("../migrations/0060_risk_freeze_evals_and_http_cache.sql");
const MIGRATION_61: &str = include_str!("../migrations/0061_routine_pipelines.sql");
const MIGRATION_62: &str = include_str!("../migrations/0062_doc_collections.sql");
const MIGRATION_63: &str = include_str!("../migrations/0063_triage_and_delivery.sql");
const MIGRATION_64: &str = include_str!("../migrations/0064_budget_policy.sql");
const MIGRATION_65: &str = include_str!("../migrations/0065_workspace_bundles.sql");
const MIGRATION_66: &str = include_str!("../migrations/0066_governance_profiles.sql");
const MIGRATION_67: &str = include_str!("../migrations/0067_mcp_integrity.sql");
const MIGRATION_68: &str = include_str!("../migrations/0068_webauthn.sql");

/// One scheduled outgoing email row (`scheduled_mail`, 0.74.13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ScheduledMailRow {
    pub id: String,
    pub user_id: String,
    pub account_label: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub body_html: Option<String>,
    pub send_at: i64,
    pub status: String,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub sent_at: Option<i64>,
}

/// Fields that may be updated on a pending scheduled email.
#[derive(Debug, Clone, Default)]
pub struct ScheduledMailPatch {
    pub to: Option<Vec<String>>,
    pub cc: Option<Vec<String>>,
    pub bcc: Option<Vec<String>>,
    pub subject: Option<String>,
    pub body: Option<String>,
    pub body_html: Option<Option<String>>,
    pub send_at: Option<i64>,
}

/// One member's account for a marketplace plugin (no secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarketplaceAccount {
    pub slug: String,
    pub account_id: String,
    pub label: String,
    pub state: String,
    pub last_error: Option<String>,
    pub last_ok_at: Option<String>,
    pub created_at: String,
}

/// One member's native GitHub connection (no token; tokens are sealed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GithubConnection {
    pub login: String,
    pub gh_user_id: i64,
    /// `connected`, `expired` or `needs_sign_in`.
    pub state: String,
    pub access_expires_at: Option<String>,
    pub refresh_expires_at: Option<String>,
    pub updated_at: String,
}

/// Fixed admin id written by migration 0008 and mirrored in
/// `kv['admin_user_id']`. Code resolves the admin through the kv entry (the
/// database is the source of truth); this constant documents the value and
/// lets tests and migrations agree without copying the literal around.
pub const ADMIN_USER_ID: &str = "00000000-0000-7000-8000-000000000001";

/// Task status for work whose outbound effect may have happened: it is never
/// replayed and waits for the owner.
pub const TASK_NEEDS_REVIEW: &str = "needs_review";

/// Per-user limits [`Store::claim_task_with`] applies when it picks a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimLimits {
    /// Running owner-facing (non-handoff) tasks one user may hold.
    pub max_turns_per_user: usize,
    /// Running handoff (subagent) tasks one user may hold.
    pub max_active_children: usize,
}

impl ClaimLimits {
    pub const UNLIMITED: Self = Self {
        max_turns_per_user: usize::MAX,
        max_active_children: usize::MAX,
    };
}
/// Task status for a turn parked until a model route is ready.
pub const TASK_WAITING_MODEL: &str = "waiting_model";

/// The acting user's role. The admin sees audit records and manages users,
/// invites, and server configuration; members act only within their own
/// scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UserRole {
    Admin,
    Member,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }
}

impl std::str::FromStr for UserRole {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            other => Err(format!("unknown user role: {other}")),
        }
    }
}

/// An account's availability. Disabled users fail closed: their sessions stop
/// authorizing and they cannot sign in until re-enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UserStatus {
    Active,
    Disabled,
}

impl UserStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }
}

impl std::str::FromStr for UserStatus {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "active" => Ok(Self::Active),
            "disabled" => Ok(Self::Disabled),
            other => Err(format!("unknown user status: {other}")),
        }
    }
}

/// One account row. `provider_subject` is namespaced per provider
/// (`microsoft:<sub>`, later `google:<sub>`, `github:<sub>`) so adding a
/// provider is configuration, never a schema change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct User {
    pub id: String,
    pub provider_subject: String,
    pub email: String,
    pub display_name: String,
    pub role: UserRole,
    pub status: UserStatus,
    pub created_at: DateTime<Utc>,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == UserRole::Admin
    }
}

/// Non-secret metadata for one invitation row (raw code is never stored).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InviteRecord {
    pub id: String,
    pub label: String,
    pub uses_total: u32,
    pub uses_left: u32,
    pub expires_at: DateTime<Utc>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl InviteRecord {
    pub fn status(&self, now: DateTime<Utc>) -> &'static str {
        if self.revoked_at.is_some() {
            "revoked"
        } else if self.uses_left == 0 {
            "exhausted"
        } else if self.expires_at <= now {
            "expired"
        } else {
            "active"
        }
    }
}

/// Result of completing a sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOutcome {
    pub user: User,
    /// True when this sign-in created the users row and consumed an invite;
    /// an existing subject signing in again needs no invite.
    pub created: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceToken {
    pub id: String,
    pub label: String,
    /// Owning user; the migration backfills existing rows to the admin and
    /// new operator CLI tokens default to the admin as well.
    pub user_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl DeviceToken {
    pub fn active_at(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|expires| expires > now)
    }
}

/// One per-user bot row. `config` is the JSON the runtime parses into
/// `config::BotConfig`; `prompt` is the system prompt text (the store and API
/// write paths cap it at 100 KB). The `enabled` column is authoritative over
/// the copy inside `config`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StoredBot {
    pub name: String,
    pub config: Value,
    pub prompt: String,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

/// One skill row created by a user. `body` is the instruction text (the
/// markdown after the frontmatter), matching what the shipped catalog exposes
/// through `skill_load`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UserSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub type StoreConnection = PooledConnection<SqliteConnectionManager>;

/// One sealed per-user data key. The plaintext DEK never reaches this layer:
/// `user_secrets` seals it under the master key and opens it again on demand.
/// `Debug` shows lengths only.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredUserKey {
    pub wrapped_dek: Vec<u8>,
    pub nonce: Vec<u8>,
}

impl std::fmt::Debug for StoredUserKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredUserKey")
            .field("wrapped_dek_bytes", &self.wrapped_dek.len())
            .field("nonce_bytes", &self.nonce.len())
            .finish()
    }
}

/// One sealed credential blob. `Debug` shows lengths only; the bytes are
/// ciphertext and are never logged either way.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredCredential {
    pub ciphertext: Vec<u8>,
    pub nonce: Vec<u8>,
    pub updated_at: DateTime<Utc>,
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredCredential")
            .field("ciphertext_bytes", &self.ciphertext.len())
            .field("nonce_bytes", &self.nonce.len())
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// Whether the acting user can use a provider, without touching the secret:
/// `own` is their own credential row, `granted` an active admin grant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CredentialStatus {
    pub own: bool,
    pub granted: bool,
}

impl CredentialStatus {
    pub fn usable(self) -> bool {
        self.own || self.granted
    }
}

/// One provider grant row. Grants carry no secret: resolution reads the
/// grantor's credential at call time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderGrant {
    pub grantor: String,
    pub grantee: String,
    pub provider: String,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl ProviderGrant {
    pub fn active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

/// One Telegram binding row: the chat pair routes to `user_id` while
/// `revoked_at` is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelegramBinding {
    pub user_id: String,
    pub telegram_user_id: i64,
    pub telegram_chat_id: i64,
    pub linked_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl TelegramBinding {
    pub fn active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

/// One scheduled routine row for visibility APIs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoutineRow {
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub next_run_at: String,
    pub last_run_for: Option<String>,
    pub config: Value,
    pub consecutive_failures: i64,
    pub paused_reason: Option<String>,
}

/// Filter parameters for [`Store::query_audit`] and CSV export (v0.75.1).
#[derive(Clone, Debug, Default)]
pub struct AuditFilter<'a> {
    /// Mandatory UID scope for non-admin callers. When `Some`, rows are filtered
    /// by `actor = user_id` regardless of any extra `actor` query filter.
    pub scoped_user_id: Option<&'a str>,
    pub actor: Option<&'a str>,
    /// Exact event name or prefix ending with `*` (e.g. `approval.*`, `boundary.*`).
    pub event: Option<&'a str>,
    pub tool: Option<&'a str>,
    /// Case-insensitive substring across `event`, `tool`, `actor`, or `details_json`.
    pub q: Option<&'a str>,
    /// RFC 3339 lower bound on `at`.
    pub since: Option<&'a str>,
    pub limit: usize,
}

/// One review-gated skill proposal staged by `skill_propose` (v0.75.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct SkillProposalRow {
    pub id: String,
    pub user_id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub rationale: String,
    pub source_conversation_id: Option<String>,
    pub source_bot: Option<String>,
    pub status: String,
    pub created_at: String,
    pub decided_at: Option<String>,
}

/// One user-owned custom tool definition (`custom_tools`, v0.75.0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct CustomToolRow {
    pub user_id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub config: Value,
    pub parameters_schema: Value,
    pub read_only: bool,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct CustomToolUpsert {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub config: Value,
    pub parameters_schema: Value,
    pub read_only: bool,
    pub enabled: bool,
}

/// One user-owned custom HTTPS MCP server (`custom_mcp_servers`, v0.75.0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct CustomMcpServerRow {
    pub user_id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub auth_header: String,
    pub auth_scheme: String,
    pub has_api_key: bool,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct CustomMcpServerUpsert {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub auth_header: String,
    pub auth_scheme: String,
    pub has_api_key: bool,
    pub enabled: bool,
}

/// Default user turns between memory refreshes for a bot.
pub const DEFAULT_REFRESH_EVERY_TURNS: u32 = 40;
pub const MIN_REFRESH_EVERY_TURNS: u32 = 5;
pub const MAX_REFRESH_EVERY_TURNS: u32 = 500;

/// One extra chat of a bot, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatRow {
    pub conversation_id: String,
    pub carried_from: Option<String>,
    pub created_at: String,
}

/// One item a watched source reported for this user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DigestItem {
    pub source: String,
    pub title: String,
    pub url: Option<String>,
    pub first_seen: String,
}

/// Per-user emergency automation freeze state (`0.75.3`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAutomationState {
    pub frozen: bool,
    pub frozen_at: Option<String>,
    pub freeze_reason: Option<String>,
    pub frozen_routines: Vec<String>,
    pub updated_at: Option<String>,
}

/// Per-user cached HTTP validators (`ETag` / `Last-Modified`) for a monitored source (`0.75.3`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceHttpCache {
    pub source: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub updated_at: String,
}

fn default_eval_bot() -> String {
    "main".to_owned()
}

/// One user-owned deterministic safety & guardrail regression test case (`0.75.3`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyEvalCase {
    pub id: String,
    pub name: String,
    pub description: String,
    pub bot: String,
    pub tool: String,
    pub args: Value,
    pub destination: String,
    pub expected_decision: String,
    pub last_passed: Option<bool>,
    pub last_actual: Option<String>,
    pub last_run_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Payload accepted when creating or updating a [`SafetyEvalCase`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SafetyEvalInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_eval_bot")]
    pub bot: String,
    pub tool: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub destination: String,
    pub expected_decision: String,
}

/// Latest recorded watch run for one configured source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceRunStatus {
    pub source: String,
    pub ok: bool,
    pub error: Option<String>,
    pub items_seen: i64,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub not_modified: bool,
}

/// A redacted audit point on a conversation timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConversationTrace {
    pub id: i64,
    pub at: String,
    pub event: String,
    pub tool: Option<String>,
    pub approval_id: Option<String>,
    pub action_id: Option<String>,
    pub canonical_hash: Option<String>,
    pub destination: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub artifact_hash: Option<String>,
}

/// Token-usage rollup over `model.used` audit rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UsageRollup {
    pub totals: UsageTotals,
    pub per_day: Vec<UsageDay>,
    pub per_bot: Vec<UsageBot>,
    pub per_model: Vec<UsageModel>,
    pub tools: Vec<UsageTool>,
}

/// Calls and tokens of one provider/model pair.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UsageModel {
    pub provider: String,
    pub model: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

/// Completed and failed runs of one tool.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UsageTool {
    pub tool: String,
    pub completed: i64,
    pub failed: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UsageTotals {
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UsageDay {
    pub day: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UsageBot {
    pub bot: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

/// The team attached to a `room:` conversation: an ordered list of bot ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationTeam {
    pub conversation_id: String,
    pub members: Vec<String>,
    pub mode: String,
    pub rules: String,
    pub updated_at: DateTime<Utc>,
}

static INIT_VEC: Once = Once::new();

fn init_sqlite_vec() {
    INIT_VEC.call_once(|| unsafe {
        use rusqlite::ffi::sqlite3_auto_extension;
        // sqlite-vec exposes the standard SQLite extension entry point; the
        // pointer cast is required by the C API and cannot be typed more
        // narrowly through rustc's signature inference.
        #[allow(clippy::missing_transmute_annotations)]
        sqlite3_auto_extension(Some(std::mem::transmute(
            sqlite_vec::sqlite3_vec_init as *const (),
        )));
    });
}

#[derive(Clone)]
pub struct Store {
    pool: Pool<SqliteConnectionManager>,
    path: PathBuf,
    dimension: usize,
    /// Woken after an event row is written so SSE streams push instead of poll.
    event_notify: Arc<tokio::sync::Notify>,
    /// Short-lived copy of recent device-token lookups; every API request
    /// resolves its bearer token. Cleared on any write that changes a token.
    token_cache: Arc<std::sync::Mutex<std::collections::HashMap<String, (Instant, DeviceToken)>>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("dimension", &self.dimension)
            .finish()
    }
}

/// A parked turn whose approval expired: the owner must be told, in plain
/// language, that nothing was sent and to ask again.
#[derive(Debug, Clone)]
pub struct ExpiredApproval {
    pub user_id: String,
    pub approval_id: String,
    pub task_id: Option<String>,
    pub turn_id: Option<String>,
    pub conversation_id: Option<String>,
}

/// One row read by the expiry sweep: approval id, action id, task id, user
/// id, turn id, conversation id.
type ExpiringApprovalRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
);

impl Store {
    pub fn open(path: impl AsRef<Path>, dimension: usize, busy_timeout_ms: u32) -> Result<Self> {
        init_sqlite_vec();
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let manager = SqliteConnectionManager::file(&path).with_init(move |connection| {
            connection.busy_timeout(Duration::from_millis(busy_timeout_ms as u64))?;
            connection.execute_batch(
                "PRAGMA journal_mode=WAL;\
                 PRAGMA synchronous=FULL;\
                 PRAGMA foreign_keys=ON;\
                 PRAGMA temp_store=MEMORY;",
            )?;
            Ok(())
        });
        let pool = Pool::builder().max_size(8).build(manager)?;
        let store = Self {
            pool,
            path,
            dimension,
            event_notify: Arc::default(),
            token_cache: Arc::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory(dimension: usize) -> Result<Self> {
        init_sqlite_vec();
        let manager = SqliteConnectionManager::memory().with_init(|connection| {
            connection.busy_timeout(Duration::from_millis(5000))?;
            connection.execute_batch(
                "PRAGMA foreign_keys=ON;\
                 PRAGMA temp_store=MEMORY;",
            )?;
            Ok(())
        });
        let pool = Pool::builder().max_size(1).build(manager)?;
        let store = Self {
            pool,
            path: PathBuf::from(":memory:"),
            dimension,
            event_notify: Arc::default(),
            token_cache: Arc::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }

    pub fn connection(&self) -> Result<StoreConnection> {
        self.pool.get().map_err(SeraError::from)
    }

    pub fn health(&self) -> Result<()> {
        let connection = self.connection()?;
        connection.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?;
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        let connection = self.connection()?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 1 {
            connection.execute_batch(MIGRATION_1)?;
            connection.pragma_update(None, "user_version", 1)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 2 {
            connection.execute_batch(MIGRATION_2)?;
            connection.pragma_update(None, "user_version", 2)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 3 {
            connection.execute_batch(MIGRATION_3)?;
            connection.pragma_update(None, "user_version", 3)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 4 {
            connection.execute_batch(MIGRATION_4)?;
            connection.pragma_update(None, "user_version", 4)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 5 {
            connection.execute_batch(MIGRATION_5)?;
            connection.pragma_update(None, "user_version", 5)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 6 {
            connection.execute_batch(MIGRATION_6)?;
            connection.pragma_update(None, "user_version", 6)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 7 {
            connection.execute_batch(MIGRATION_7)?;
            connection.pragma_update(None, "user_version", 7)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 8 {
            connection.execute_batch(MIGRATION_8)?;
            connection.pragma_update(None, "user_version", 8)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 9 {
            connection.execute_batch(MIGRATION_9)?;
            connection.pragma_update(None, "user_version", 9)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 10 {
            connection.execute_batch(MIGRATION_10)?;
            connection.pragma_update(None, "user_version", 10)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 11 {
            connection.execute_batch(MIGRATION_11)?;
            connection.pragma_update(None, "user_version", 11)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 12 {
            connection.execute_batch(MIGRATION_12)?;
            connection.pragma_update(None, "user_version", 12)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 13 {
            connection.execute_batch(MIGRATION_13)?;
            connection.pragma_update(None, "user_version", 13)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 14 {
            connection.execute_batch(MIGRATION_14)?;
            connection.pragma_update(None, "user_version", 14)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 15 {
            connection.execute_batch(MIGRATION_15)?;
            connection.pragma_update(None, "user_version", 15)?;
        }
        // 0016 belongs to a parallel branch; the numbers only need to rise.
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 17 {
            connection.execute_batch(MIGRATION_17)?;
            connection.pragma_update(None, "user_version", 17)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 18 {
            connection.execute_batch(MIGRATION_18)?;
            connection.pragma_update(None, "user_version", 18)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 19 {
            connection.execute_batch(MIGRATION_19)?;
            connection.pragma_update(None, "user_version", 19)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 21 {
            connection.execute_batch(MIGRATION_21)?;
            connection.pragma_update(None, "user_version", 21)?;
        }
        // 0022-0024 are unused; the numbers only need to rise.
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 25 {
            connection.execute_batch(MIGRATION_25)?;
            connection.pragma_update(None, "user_version", 25)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 26 {
            connection.execute_batch(MIGRATION_26)?;
            crate::memory::backfill_content_hashes(&connection)?;
            connection.pragma_update(None, "user_version", 26)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 27 {
            connection.execute_batch(MIGRATION_27)?;
            connection.pragma_update(None, "user_version", 27)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 28 {
            connection.execute_batch(MIGRATION_28)?;
            connection.pragma_update(None, "user_version", 28)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 29 {
            connection.execute_batch(MIGRATION_29)?;
            connection.pragma_update(None, "user_version", 29)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 30 {
            connection.execute_batch(MIGRATION_30)?;
            connection.pragma_update(None, "user_version", 30)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 31 {
            connection.execute_batch(MIGRATION_31)?;
            connection.pragma_update(None, "user_version", 31)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 32 {
            connection.execute_batch(MIGRATION_32)?;
            connection.pragma_update(None, "user_version", 32)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 33 {
            connection.execute_batch(MIGRATION_33)?;
            connection.pragma_update(None, "user_version", 33)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 34 {
            connection.execute_batch(MIGRATION_34)?;
            connection.pragma_update(None, "user_version", 34)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 35 {
            connection.execute_batch(MIGRATION_35)?;
            connection.pragma_update(None, "user_version", 35)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 36 {
            connection.execute_batch(MIGRATION_36)?;
            connection.pragma_update(None, "user_version", 36)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 37 {
            connection.execute_batch(MIGRATION_37)?;
            connection.pragma_update(None, "user_version", 37)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 38 {
            connection.execute_batch(MIGRATION_38)?;
            connection.pragma_update(None, "user_version", 38)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 39 {
            connection.execute_batch(MIGRATION_39)?;
            connection.pragma_update(None, "user_version", 39)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 40 {
            connection.execute_batch(MIGRATION_40)?;
            connection.pragma_update(None, "user_version", 40)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 41 {
            connection.execute_batch(MIGRATION_41)?;
            connection.pragma_update(None, "user_version", 41)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 42 {
            connection.execute_batch(MIGRATION_42)?;
            connection.pragma_update(None, "user_version", 42)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 43 {
            connection.execute_batch(MIGRATION_43)?;
            connection.pragma_update(None, "user_version", 43)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 44 {
            connection.execute_batch(MIGRATION_44)?;
            connection.pragma_update(None, "user_version", 44)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 45 {
            connection.execute_batch(MIGRATION_45)?;
            connection.pragma_update(None, "user_version", 45)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 46 {
            connection.execute_batch(MIGRATION_46)?;
            let has_digest: bool = connection
                .prepare("SELECT 1 FROM pragma_table_info('alert_settings') WHERE name = 'weekly_digest'")?
                .exists([])?;
            if !has_digest {
                connection.execute_batch(
                    "ALTER TABLE alert_settings ADD COLUMN weekly_digest INTEGER NOT NULL DEFAULT 1;",
                )?;
            }
            connection.pragma_update(None, "user_version", 46)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 47 {
            connection.execute_batch(MIGRATION_47)?;
            let has_cached: bool = connection
                .prepare(
                    "SELECT 1 FROM pragma_table_info('model_prices') WHERE name = 'cached_per_m'",
                )?
                .exists([])?;
            if !has_cached {
                connection
                    .execute_batch("ALTER TABLE model_prices ADD COLUMN cached_per_m REAL;")?;
            }
            connection.pragma_update(None, "user_version", 47)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 48 {
            connection.execute_batch(MIGRATION_48)?;
            connection.pragma_update(None, "user_version", 48)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 49 {
            connection.execute_batch(MIGRATION_49)?;
            for (column, definition) in [
                ("morning_brief", "INTEGER NOT NULL DEFAULT 1"),
                ("brief_hour_utc", "INTEGER"),
                ("email_triage", "INTEGER NOT NULL DEFAULT 0"),
                ("triage_hour_utc", "INTEGER"),
                ("memory_review", "INTEGER NOT NULL DEFAULT 1"),
            ] {
                let present: bool = connection
                    .prepare("SELECT 1 FROM pragma_table_info('alert_settings') WHERE name = ?1")?
                    .exists([column])?;
                if !present {
                    connection.execute_batch(&format!(
                        "ALTER TABLE alert_settings ADD COLUMN {column} {definition};"
                    ))?;
                }
            }
            connection.pragma_update(None, "user_version", 49)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 50 {
            connection.execute_batch(MIGRATION_50)?;
            connection.pragma_update(None, "user_version", 50)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 51 {
            connection.execute_batch(MIGRATION_51)?;
            connection.pragma_update(None, "user_version", 51)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 52 {
            for (column, definition) in [
                ("attempts", "INTEGER NOT NULL DEFAULT 0"),
                ("claimed_at", "INTEGER"),
                ("kind", "TEXT NOT NULL DEFAULT 'later'"),
            ] {
                let present: bool = connection
                    .prepare("SELECT 1 FROM pragma_table_info('scheduled_mail') WHERE name = ?1")?
                    .exists([column])?;
                if !present {
                    connection.execute_batch(&format!(
                        "ALTER TABLE scheduled_mail ADD COLUMN {column} {definition};"
                    ))?;
                }
            }
            connection.execute_batch(MIGRATION_52)?;
            connection.pragma_update(None, "user_version", 52)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 53 {
            connection.execute_batch(MIGRATION_53)?;
            connection.pragma_update(None, "user_version", 53)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 54 {
            connection.execute_batch(MIGRATION_54)?;
            // Idempotent column add: fixtures re-run migrations on databases
            // that already migrated (like the 0052 block above).
            let present: bool = connection
                .prepare(
                    "SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'branched_from'",
                )?
                .exists([])?;
            if !present {
                connection
                    .execute_batch("ALTER TABLE conversations ADD COLUMN branched_from TEXT;")?;
            }
            connection.pragma_update(None, "user_version", 54)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 55 {
            connection.execute_batch(MIGRATION_55)?;
            connection.pragma_update(None, "user_version", 55)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 56 {
            for (table, col, ddl) in [
                (
                    "chat_attachments",
                    "artifact_hash",
                    "ALTER TABLE chat_attachments ADD COLUMN artifact_hash TEXT;",
                ),
                (
                    "memories",
                    "scope",
                    "ALTER TABLE memories ADD COLUMN scope TEXT NOT NULL DEFAULT 'general';",
                ),
                (
                    "memories",
                    "expires_at",
                    "ALTER TABLE memories ADD COLUMN expires_at TEXT;",
                ),
            ] {
                let present: bool = connection
                    .prepare(&format!(
                        "SELECT 1 FROM pragma_table_info('{table}') WHERE name = '{col}'"
                    ))?
                    .exists([])?;
                if !present {
                    connection.execute_batch(ddl)?;
                }
            }
            connection.execute_batch(MIGRATION_56)?;
            connection.pragma_update(None, "user_version", 56)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 57 {
            for (col, ddl) in [
                ("id", "ALTER TABLE invites ADD COLUMN id TEXT;"),
                (
                    "uses_total",
                    "ALTER TABLE invites ADD COLUMN uses_total INTEGER;",
                ),
                (
                    "label",
                    "ALTER TABLE invites ADD COLUMN label TEXT NOT NULL DEFAULT '';",
                ),
                (
                    "revoked_at",
                    "ALTER TABLE invites ADD COLUMN revoked_at TEXT;",
                ),
            ] {
                let present: bool = connection
                    .prepare(&format!(
                        "SELECT 1 FROM pragma_table_info('invites') WHERE name = '{col}'"
                    ))?
                    .exists([])?;
                if !present {
                    connection.execute_batch(ddl)?;
                }
            }
            connection.execute_batch(
                "UPDATE invites SET id = substr(code_hash, 1, 16) WHERE id IS NULL;
                 UPDATE invites SET uses_total = uses_left WHERE uses_total IS NULL;
                 CREATE UNIQUE INDEX IF NOT EXISTS idx_invites_id ON invites(id);",
            )?;
            let _ = MIGRATION_57;
            connection.pragma_update(None, "user_version", 57)?;
        }
        if version < 58 {
            connection.execute_batch(MIGRATION_58)?;
            connection.pragma_update(None, "user_version", 58)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 59 {
            connection.execute_batch(MIGRATION_59)?;
            for (col, ddl) in [
                (
                    "consecutive_failures",
                    "ALTER TABLE routines ADD COLUMN consecutive_failures INTEGER NOT NULL DEFAULT 0;",
                ),
                (
                    "paused_reason",
                    "ALTER TABLE routines ADD COLUMN paused_reason TEXT;",
                ),
            ] {
                let present: bool = connection
                    .prepare(&format!(
                        "SELECT 1 FROM pragma_table_info('routines') WHERE name = '{col}'"
                    ))?
                    .exists([])?;
                if !present {
                    connection.execute_batch(ddl)?;
                }
            }
            connection.pragma_update(None, "user_version", 59)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 60 {
            let has_not_modified: bool = connection
                .prepare(
                    "SELECT 1 FROM pragma_table_info('source_runs') WHERE name = 'not_modified'",
                )?
                .exists([])?;
            if !has_not_modified {
                connection.execute_batch(
                    "ALTER TABLE source_runs ADD COLUMN not_modified INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            connection.execute_batch(MIGRATION_60)?;
            connection.pragma_update(None, "user_version", 60)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 61 {
            connection.execute_batch(MIGRATION_61)?;
            for (col, ddl) in [
                (
                    "parent_hash",
                    "ALTER TABLE conversation_artifacts ADD COLUMN parent_hash TEXT;",
                ),
                (
                    "produced_by_run_id",
                    "ALTER TABLE conversation_artifacts ADD COLUMN produced_by_run_id TEXT;",
                ),
            ] {
                let present: bool = connection
                    .prepare(&format!(
                        "SELECT 1 FROM pragma_table_info('conversation_artifacts') WHERE name = '{col}'"
                    ))?
                    .exists([])?;
                if !present {
                    connection.execute_batch(ddl)?;
                }
            }
            connection.pragma_update(None, "user_version", 61)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 62 {
            connection.execute_batch(MIGRATION_62)?;
            connection.pragma_update(None, "user_version", 62)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 63 {
            let has_triage: bool = connection
                .prepare(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'triage_items'",
                )?
                .exists([])?;
            if !has_triage {
                connection.execute_batch(MIGRATION_63)?;
            }
            connection.pragma_update(None, "user_version", 63)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 64 {
            connection.execute_batch(MIGRATION_64)?;
            connection.pragma_update(None, "user_version", 64)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 65 {
            connection.execute_batch(MIGRATION_65)?;
            connection.pragma_update(None, "user_version", 65)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 66 {
            connection.execute_batch(MIGRATION_66)?;
            connection.pragma_update(None, "user_version", 66)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 67 {
            connection.execute_batch(MIGRATION_67)?;
            connection.pragma_update(None, "user_version", 67)?;
        }
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 68 {
            connection.execute_batch(MIGRATION_68)?;
            connection.pragma_update(None, "user_version", 68)?;
        }
        // VACUUM INTO (backups) may renumber rowids; rebuild the external-content
        // FTS index only when its row count no longer matches `memories`.
        crate::memory::refresh_fts_if_stale(&connection);
        let stored_dimension: Option<String> = connection
            .query_row(
                "SELECT value FROM kv WHERE key = 'embedding_dimension'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(stored) = stored_dimension {
            let stored: usize = stored
                .parse()
                .map_err(|_| SeraError::Internal("invalid stored embedding dimension".into()))?;
            if stored != self.dimension {
                return Err(SeraError::Config(format!(
                    "embedding dimension changed from {stored} to {}; reindex required",
                    self.dimension
                )));
            }
        } else {
            connection.execute(
                "INSERT INTO kv(key, value, updated_at) VALUES ('embedding_dimension', ?1, ?2)",
                params![self.dimension.to_string(), now_string()],
            )?;
        }
        connection.execute_batch(&format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS chunk_vectors USING vec0(chunk_id TEXT PRIMARY KEY, embedding float[{}]);",
            self.dimension
        ))?;
        Ok(())
    }

    /// Insert or replace one bot row for the acting user. Seeding and the
    /// prompt-repair path use this; the API's create path uses
    /// [`Store::insert_bot`] so a duplicate is an explicit conflict.
    pub fn upsert_bot(
        &self,
        user_id: &str,
        name: &str,
        config: &Value,
        prompt: &str,
        enabled: bool,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO bots(user_id, name, config_json, prompt, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id, name) DO UPDATE SET
                 config_json=excluded.config_json,
                 prompt=excluded.prompt,
                 enabled=excluded.enabled,
                 updated_at=excluded.updated_at",
            params![
                user_id,
                name,
                serde_json::to_string(config)?,
                prompt,
                enabled as i64,
                now_string()
            ],
        )?;
        Ok(())
    }

    /// Insert a bot row for the acting user. Returns false when the user
    /// already owns a bot with that name; another user's row never conflicts.
    pub fn insert_bot(
        &self,
        user_id: &str,
        name: &str,
        config: &Value,
        prompt: &str,
        enabled: bool,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "INSERT INTO bots(user_id, name, config_json, prompt, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id, name) DO NOTHING",
            params![
                user_id,
                name,
                serde_json::to_string(config)?,
                prompt,
                enabled as i64,
                now_string()
            ],
        )?;
        Ok(changed == 1)
    }

    /// Replace the behavior config, prompt, and enabled flag of one bot owned
    /// by the acting user. Returns false when the row does not exist or
    /// belongs to another user.
    pub fn update_bot(
        &self,
        user_id: &str,
        name: &str,
        config: &Value,
        prompt: &str,
        enabled: bool,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE bots SET config_json = ?3, prompt = ?4, enabled = ?5, updated_at = ?6
             WHERE user_id = ?1 AND name = ?2",
            params![
                user_id,
                name,
                serde_json::to_string(config)?,
                prompt,
                enabled as i64,
                now_string()
            ],
        )?;
        Ok(changed == 1)
    }

    /// Fill an empty prompt on one of the acting user's bot rows. Used by the
    /// startup repair for rows that migration 0010 backfilled without prompt
    /// text (SQL cannot read the prompt files).
    pub fn set_bot_prompt(&self, user_id: &str, name: &str, prompt: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE bots SET prompt = ?3, updated_at = ?4 WHERE user_id = ?1 AND name = ?2",
            params![user_id, name, prompt, now_string()],
        )?;
        Ok(changed == 1)
    }

    /// Delete one bot owned by the acting user. Returns false when the row
    /// does not exist or belongs to another user.
    pub fn delete_bot(&self, user_id: &str, name: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM bots WHERE user_id = ?1 AND name = ?2",
            params![user_id, name],
        )?;
        Ok(changed == 1)
    }

    /// The acting user's fleet rows, ordered by bot name.
    pub fn list_bots(&self, user_id: &str) -> Result<Vec<StoredBot>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT name, config_json, prompt, enabled, updated_at
             FROM bots WHERE user_id = ?1 ORDER BY name",
        )?;
        let rows = statement.query_map(params![user_id], stored_bot_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// One bot of the acting user; another user's bot is indistinguishable
    /// from a missing one.
    pub fn get_bot(&self, user_id: &str, name: &str) -> Result<Option<StoredBot>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT name, config_json, prompt, enabled, updated_at
                 FROM bots WHERE user_id = ?1 AND name = ?2",
                params![user_id, name],
                stored_bot_from_row,
            )
            .optional()?)
    }

    pub fn count_bots(&self, user_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM bots WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    /// Insert one user-created skill. Returns false when the acting user
    /// already owns a skill with that id; another user's row never conflicts.
    pub fn insert_user_skill(
        &self,
        user_id: &str,
        id: &str,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let stamp = now_string();
        let changed = connection.execute(
            "INSERT INTO user_skills(user_id, id, name, description, body, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(user_id, id) DO NOTHING",
            params![user_id, id, name, description, body, stamp],
        )?;
        Ok(changed == 1)
    }

    /// The acting user's own skill rows, ordered by id.
    pub fn list_user_skills(&self, user_id: &str) -> Result<Vec<UserSkill>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, name, description, body, created_at, updated_at
             FROM user_skills WHERE user_id = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map(params![user_id], user_skill_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// One user-created skill of the acting user; another user's skill is
    /// indistinguishable from a missing one.
    pub fn get_user_skill(&self, user_id: &str, id: &str) -> Result<Option<UserSkill>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT id, name, description, body, created_at, updated_at
                 FROM user_skills WHERE user_id = ?1 AND id = ?2",
                params![user_id, id],
                user_skill_from_row,
            )
            .optional()?)
    }

    /// Delete one user-created skill of the acting user. Used to roll back a
    /// failed audit write after a successful insert.
    pub fn delete_user_skill(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM user_skills WHERE user_id = ?1 AND id = ?2",
            params![user_id, id],
        )?;
        Ok(changed == 1)
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO kv(key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![key, value, now_string()],
        )?;
        Ok(())
    }

    /// The acting user's record of what the shipped bot templates offered
    /// (see `fleet::FleetRegistry::seed`). The user id is part of the key, so
    /// one user's record is never read or written for another.
    pub fn fleet_offerings(&self, user_id: &str) -> Result<Option<String>> {
        self.kv_get(&fleet_offerings_key(user_id))
    }

    pub fn set_fleet_offerings(&self, user_id: &str, value: &str) -> Result<()> {
        self.kv_set(&fleet_offerings_key(user_id), value)
    }

    /// The reply mode selected for one conversation: `text`, `voice`, or
    /// `auto` (0.68: voice when the member's last message was a voice note).
    ///
    /// The key carries the user id because conversation ids such as `dir:main`
    /// are not globally unique across accounts. An unset or unrecognized value
    /// reads as `text`, so a corrupt row never silently starts sending audio.
    pub fn reply_mode(&self, user_id: &str, conversation_id: &str) -> Result<String> {
        let key = format!("reply_mode:{user_id}:{conversation_id}");
        Ok(match self.kv_get(&key)? {
            Some(value) if value == "voice" => "voice".into(),
            Some(value) if value == "auto" => "auto".into(),
            _ => "text".into(),
        })
    }

    /// Persist the reply mode for one conversation of one user.
    pub fn set_reply_mode(&self, user_id: &str, conversation_id: &str, mode: &str) -> Result<()> {
        if !matches!(mode, "text" | "voice" | "auto") {
            return Err(SeraError::Validation(
                "reply mode must be 'text', 'voice' or 'auto'".into(),
            ));
        }
        let key = format!("reply_mode:{user_id}:{conversation_id}");
        self.kv_set(&key, mode)
    }

    /// Remember whether the member's latest message in a chat was a voice
    /// note, for `auto` reply mode (0.68).
    pub fn note_inbound_voice(
        &self,
        user_id: &str,
        conversation_id: &str,
        voice: bool,
    ) -> Result<()> {
        let key = format!("inbound_voice:{user_id}:{conversation_id}");
        self.kv_set(&key, if voice { "1" } else { "0" })
    }

    /// Whether this turn's reply should be spoken: `voice` mode, or `auto`
    /// with a voice note as the member's latest message.
    pub fn speak_reply(&self, user_id: &str, conversation_id: &str) -> Result<bool> {
        Ok(match self.reply_mode(user_id, conversation_id)?.as_str() {
            "voice" => true,
            "auto" => {
                let key = format!("inbound_voice:{user_id}:{conversation_id}");
                self.kv_get(&key)?.as_deref() == Some("1")
            }
            _ => false,
        })
    }

    /// Insert a device token row. Only the SHA-256 hash is ever stored; the
    /// caller keeps the plaintext. `user_id: None` means the operator CLI
    /// minted the token, so it belongs to the admin account.
    pub fn insert_device_token(
        &self,
        id: &str,
        label: &str,
        token_hash: &str,
        user_id: Option<&str>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        // Resolve before taking a pooled connection: `admin_user_id` needs
        // one itself, and the in-memory pool holds a single connection.
        let user_id = match user_id {
            Some(user_id) => user_id.to_owned(),
            None => self.admin_user_id()?,
        };
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO device_tokens(id, label, token_hash, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                label,
                token_hash,
                user_id,
                now_string(),
                expires_at.map(to_string)
            ],
        )?;
        Ok(())
    }

    /// How long a device-token lookup may be served from memory.
    const TOKEN_CACHE_TTL: Duration = Duration::from_secs(5);
    const TOKEN_CACHE_MAX: usize = 256;

    pub fn device_token_by_hash(&self, token_hash: &str) -> Result<Option<DeviceToken>> {
        if let Ok(cache) = self.token_cache.lock()
            && let Some((at, record)) = cache.get(token_hash)
            && at.elapsed() < Self::TOKEN_CACHE_TTL
        {
            return Ok(Some(record.clone()));
        }
        let connection = self.connection()?;
        let record = connection
            .query_row(
                "SELECT id, label, user_id, created_at, last_used_at, expires_at, revoked_at
                 FROM device_tokens WHERE token_hash = ?1",
                params![token_hash],
                device_token_from_row,
            )
            .optional()?;
        if let Some(record) = &record
            && let Ok(mut cache) = self.token_cache.lock()
        {
            if cache.len() >= Self::TOKEN_CACHE_MAX {
                cache.retain(|_, (at, _)| at.elapsed() < Self::TOKEN_CACHE_TTL);
            }
            if cache.len() < Self::TOKEN_CACHE_MAX {
                cache.insert(token_hash.to_owned(), (Instant::now(), record.clone()));
            }
        }
        Ok(record)
    }

    fn forget_cached_tokens(&self) {
        if let Ok(mut cache) = self.token_cache.lock() {
            cache.clear();
        }
    }

    pub fn list_device_tokens(&self) -> Result<Vec<DeviceToken>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, label, user_id, created_at, last_used_at, expires_at, revoked_at
             FROM device_tokens ORDER BY created_at DESC, id",
        )?;
        let rows = statement.query_map([], device_token_from_row)?;
        let mut tokens = Vec::new();
        for row in rows {
            tokens.push(row?);
        }
        Ok(tokens)
    }

    /// Marks a token revoked. Returns false only when the id does not exist.
    pub fn revoke_device_token(&self, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE device_tokens SET revoked_at = COALESCE(revoked_at, ?2) WHERE id = ?1",
            params![id, now_string()],
        )?;
        self.forget_cached_tokens();
        Ok(changed > 0)
    }

    /// Records use at most once per hour to keep token checks read-mostly.
    pub fn touch_device_token(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE device_tokens SET last_used_at = ?2
             WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at < ?3)",
            params![
                id,
                to_string(at),
                to_string(at - chrono::Duration::hours(1))
            ],
        )?;
        Ok(())
    }

    /// Push a live session's expiry out to `expires_at`. Never shortens it and
    /// never touches a revoked token. Returns whether the row changed.
    pub fn extend_device_token(&self, id: &str, expires_at: DateTime<Utc>) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE device_tokens SET expires_at = ?2
             WHERE id = ?1 AND revoked_at IS NULL
               AND expires_at IS NOT NULL AND expires_at < ?2",
            params![id, to_string(expires_at)],
        )?;
        self.forget_cached_tokens();
        Ok(changed == 1)
    }

    // ---- Users, invites, and sessions (multi-user phase 1) ----

    /// The bootstrap admin id recorded by migration 0008. The kv entry is the
    /// source of truth so a restored database keeps working without config.
    pub fn admin_user_id(&self) -> Result<String> {
        self.kv_get("admin_user_id")?
            .ok_or_else(|| SeraError::Internal("admin user is missing; run migrations".into()))
    }

    /// The bootstrap admin account, or `None` before migration 0008.
    pub fn admin_user(&self) -> Result<Option<User>> {
        let id = match self.kv_get("admin_user_id")? {
            Some(id) => id,
            None => return Ok(None),
        };
        self.get_user(&id)
    }

    pub fn get_user(&self, id: &str) -> Result<Option<User>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT id, provider_subject, email, display_name, role, status, created_at
                 FROM users WHERE id = ?1",
                params![id],
                user_from_row,
            )
            .optional()?)
    }

    pub fn get_user_by_subject(&self, provider_subject: &str) -> Result<Option<User>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT id, provider_subject, email, display_name, role, status, created_at
                 FROM users WHERE provider_subject = ?1",
                params![provider_subject],
                user_from_row,
            )
            .optional()?)
    }

    /// All accounts, oldest first. Bounded: the deployment is a small trusted
    /// circle, and the cap turns runaway growth into an explicit error.
    pub fn list_users(&self) -> Result<Vec<User>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, provider_subject, email, display_name, role, status, created_at
             FROM users ORDER BY created_at ASC, id LIMIT 500",
        )?;
        let rows = statement.query_map([], user_from_row)?;
        let mut users = Vec::new();
        for row in rows {
            users.push(row?);
        }
        Ok(users)
    }

    pub fn user_count(&self) -> Result<usize> {
        let connection = self.connection()?;
        let count: i64 =
            connection.query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    /// Insert a member account. The invite must already be consumed: the only
    /// authenticated creation path is [`Store::complete_login`], which keeps
    /// invite redemption and row creation one transaction.
    pub fn create_user(
        &self,
        provider_subject: &str,
        email: &str,
        display_name: &str,
    ) -> Result<User> {
        validate_user_fields(provider_subject, email, display_name)?;
        let user = User {
            id: new_id(),
            provider_subject: provider_subject.to_owned(),
            email: email.to_owned(),
            display_name: display_name.to_owned(),
            role: UserRole::Member,
            status: UserStatus::Active,
            created_at: utc_now(),
        };
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO users(id, provider_subject, email, display_name, role, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                user.id,
                user.provider_subject,
                user.email,
                user.display_name,
                user.role.as_str(),
                user.status.as_str(),
                to_string(user.created_at),
            ],
        )?;
        Ok(user)
    }

    /// Enable or disable an account. Returns false only when the id is
    /// unknown. A disabled user's existing sessions stop authorizing
    /// immediately (`session_user` checks the status), and they cannot sign
    /// in again until re-enabled.
    pub fn set_user_status(&self, id: &str, status: UserStatus) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE users SET status = ?2 WHERE id = ?1",
            params![id, status.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Store an invitation. The raw code is passed once and only its SHA-256
    /// hash is stored; the caller shows the raw code to the invitee exactly
    /// once. `uses` is bounded so a leaked code cannot mint an unbounded
    /// number of accounts.
    pub fn mint_invite(
        &self,
        code: &str,
        uses: u32,
        expires_at: DateTime<Utc>,
        created_by: &str,
    ) -> Result<()> {
        self.mint_invite_with_meta(code, uses, expires_at, created_by, "")?;
        Ok(())
    }

    /// Store an invitation with an optional admin label/note and return its
    /// non-secret [`InviteRecord`].
    pub fn mint_invite_with_meta(
        &self,
        code: &str,
        uses: u32,
        expires_at: DateTime<Utc>,
        created_by: &str,
        label: &str,
    ) -> Result<InviteRecord> {
        let code = code.trim();
        if code.is_empty() || code.len() > 256 || code.chars().any(char::is_control) {
            return Err(SeraError::Validation(
                "invite code must be 1-256 characters without control characters".into(),
            ));
        }
        if uses == 0 || uses > 100 {
            return Err(SeraError::Validation(
                "invite uses must be between 1 and 100".into(),
            ));
        }
        let label = label.trim();
        if label.chars().count() > 120 || label.chars().any(char::is_control) {
            return Err(SeraError::Validation(
                "invite label must be at most 120 characters without control characters".into(),
            ));
        }
        let id = uuid::Uuid::now_v7().to_string();
        let created_at = Utc::now();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO invites(id, code_hash, uses_total, uses_left, label, expires_at, created_by, created_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
            params![
                id,
                sha256_hex(code),
                uses as i64,
                uses as i64,
                label,
                to_string(expires_at),
                created_by,
                to_string(created_at),
            ],
        )?;
        Ok(InviteRecord {
            id,
            label: label.to_owned(),
            uses_total: uses,
            uses_left: uses,
            expires_at,
            created_by: created_by.to_owned(),
            created_at,
            revoked_at: None,
        })
    }

    /// List invitations, newest first (never exposes `code_hash`).
    pub fn list_invites(&self, limit: usize) -> Result<Vec<InviteRecord>> {
        let limit = limit.clamp(1, 200) as i64;
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT COALESCE(id, substr(code_hash, 1, 16)), label, COALESCE(uses_total, uses_left),
                    uses_left, expires_at, created_by, created_at, revoked_at
             FROM invites
             ORDER BY created_at DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit], |row| {
            let uses_total = row.get::<_, i64>(2)?.max(0) as u32;
            let uses_left = row.get::<_, i64>(3)?.max(0) as u32;
            let expires_raw: String = row.get(4)?;
            let created_raw: String = row.get(6)?;
            let revoked_raw: Option<String> = row.get(7)?;
            Ok(InviteRecord {
                id: row.get(0)?,
                label: row.get(1)?,
                uses_total,
                uses_left,
                expires_at: parse_datetime(&expires_raw),
                created_by: row.get(5)?,
                created_at: parse_datetime(&created_raw),
                revoked_at: revoked_raw.as_deref().map(parse_datetime),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Revoke an active invitation by id. Returns `true` if a row was revoked.
    pub fn revoke_invite(&self, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE invites SET revoked_at = ?2, uses_left = 0
             WHERE id = ?1 AND revoked_at IS NULL",
            params![id, now_string()],
        )?;
        Ok(changed > 0)
    }

    /// Whether an invite can still be redeemed right now. Checked at
    /// `login_start` so a stale code never reaches the identity provider;
    /// the authoritative consumption happens in [`Store::complete_login`].
    pub fn invite_is_redeemable(&self, code_hash: &str) -> Result<bool> {
        let connection = self.connection()?;
        let found = connection
            .query_row(
                "SELECT 1 FROM invites
                 WHERE code_hash = ?1 AND uses_left > 0 AND expires_at > ?2 AND revoked_at IS NULL",
                params![code_hash, now_string()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Consume one use of an invite, transactionally. Fails closed when the
    /// invite is unknown, exhausted, expired, or revoked; concurrent consumers race
    /// on the conditional update, so exactly one of them wins.
    pub fn consume_invite(&self, code_hash: &str) -> Result<()> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE invites SET uses_left = uses_left - 1
             WHERE code_hash = ?1 AND uses_left > 0 AND expires_at > ?2 AND revoked_at IS NULL",
            params![code_hash, now_string()],
        )?;
        if changed == 0 {
            return Err(SeraError::InvalidState(
                "invitation is unknown, expired, revoked, or exhausted".into(),
            ));
        }
        Ok(())
    }

    /// Upsert the account for a verified OIDC subject, atomically.
    ///
    /// Existing subject: the profile fields the provider reported are
    /// refreshed and no invite is touched. New subject: the user cap is
    /// checked, one invite use is consumed, and the row is created inside a
    /// single transaction — a concurrent double-spend of the same invite
    /// fails closed for the loser, and the cap cannot be raced past.
    pub fn complete_login(
        &self,
        provider_subject: &str,
        email: &str,
        display_name: &str,
        invite_code_hash: Option<&str>,
        max_users: usize,
    ) -> Result<LoginOutcome> {
        self.complete_login_claiming(
            provider_subject,
            email,
            display_name,
            invite_code_hash,
            max_users,
            None,
        )
    }

    /// [`Self::complete_login`] plus the one-time admin claim: when the
    /// subject is new, the bootstrap admin row still carries its placeholder
    /// `local:` subject, and the verified `email` equals `admin_email`
    /// (case-insensitive), that subject is linked to the existing admin row
    /// instead of creating a user. No invite is needed and no user cap
    /// applies, so the backfilled data stays with the admin account.
    pub fn complete_login_claiming(
        &self,
        provider_subject: &str,
        email: &str,
        display_name: &str,
        invite_code_hash: Option<&str>,
        max_users: usize,
        admin_email: Option<&str>,
    ) -> Result<LoginOutcome> {
        validate_user_fields(provider_subject, email, display_name)?;
        if max_users == 0 {
            return Err(SeraError::InvalidState(
                "the user limit is zero; sign-in is closed".into(),
            ));
        }
        let connection = self.connection()?;
        let transaction = connection.unchecked_transaction()?;
        if let Some(existing) = transaction
            .query_row(
                "SELECT id, provider_subject, email, display_name, role, status, created_at
                 FROM users WHERE provider_subject = ?1",
                params![provider_subject],
                user_from_row,
            )
            .optional()?
        {
            transaction.execute(
                "UPDATE users SET email = ?2, display_name = ?3 WHERE id = ?1",
                params![existing.id, email, display_name],
            )?;
            transaction.commit()?;
            return Ok(LoginOutcome {
                user: User {
                    email: email.to_owned(),
                    display_name: display_name.to_owned(),
                    ..existing
                },
                created: false,
            });
        }
        if let Some(admin_email) = admin_email.map(str::trim).filter(|e| !e.is_empty())
            && !email.is_empty()
            && email.eq_ignore_ascii_case(admin_email)
        {
            let admin_id: Option<String> = transaction
                .query_row(
                    "SELECT value FROM kv WHERE key = 'admin_user_id'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(admin_id) = admin_id {
                let changed = transaction.execute(
                    "UPDATE users SET provider_subject = ?2, email = ?3, display_name = ?4
                     WHERE id = ?1 AND role = 'admin' AND status = 'active'
                       AND provider_subject LIKE 'local:%'",
                    params![admin_id, provider_subject, email, display_name],
                )?;
                if changed == 1 {
                    let admin = transaction.query_row(
                        "SELECT id, provider_subject, email, display_name, role, status, created_at
                         FROM users WHERE id = ?1",
                        params![admin_id],
                        user_from_row,
                    )?;
                    transaction.commit()?;
                    return Ok(LoginOutcome {
                        user: admin,
                        created: false,
                    });
                }
            }
        }
        let count: i64 =
            transaction.query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))?;
        if count.max(0) as usize >= max_users {
            return Err(SeraError::InvalidState(format!(
                "the user limit ({max_users}) is reached; ask the admin to raise it"
            )));
        }
        let Some(invite_code_hash) = invite_code_hash else {
            return Err(SeraError::Forbidden(
                "an invitation is required to create an account".into(),
            ));
        };
        let changed = transaction.execute(
            "UPDATE invites SET uses_left = uses_left - 1
             WHERE code_hash = ?1 AND uses_left > 0 AND expires_at > ?2",
            params![invite_code_hash, now_string()],
        )?;
        if changed == 0 {
            return Err(SeraError::InvalidState(
                "invitation is unknown, expired, or exhausted".into(),
            ));
        }
        let user = User {
            id: new_id(),
            provider_subject: provider_subject.to_owned(),
            email: email.to_owned(),
            display_name: display_name.to_owned(),
            role: UserRole::Member,
            status: UserStatus::Active,
            created_at: utc_now(),
        };
        transaction.execute(
            "INSERT INTO users(id, provider_subject, email, display_name, role, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                user.id,
                user.provider_subject,
                user.email,
                user.display_name,
                user.role.as_str(),
                user.status.as_str(),
                to_string(user.created_at),
            ],
        )?;
        transaction.commit()?;
        Ok(LoginOutcome {
            user,
            created: true,
        })
    }

    /// Session token length in bytes; the hex token the caller sees is twice
    /// this. Same shape as the operator CLI device tokens.
    pub const SESSION_TOKEN_BYTES: usize = 32;
    /// Sessions are bounded to five years so a stray long TTL cannot mint a
    /// effectively permanent credential.
    pub const MAX_SESSION_TTL: chrono::Duration = chrono::Duration::days(5 * 365);
    /// Label stored on session rows so `serabot token list` can tell them
    /// apart from operator CLI tokens.
    pub const SESSION_LABEL: &str = "session";

    /// Mint an opaque session for `user_id` and return the raw token exactly
    /// once. Only the SHA-256 hash is stored; nothing else in the process
    /// keeps the plaintext. Fails closed for unknown or disabled users.
    pub fn mint_session(&self, user_id: &str, ttl: chrono::Duration) -> Result<String> {
        let user = self
            .get_user(user_id)?
            .ok_or_else(|| SeraError::NotFound(format!("user {user_id}")))?;
        if user.status != UserStatus::Active {
            return Err(SeraError::InvalidState(
                "this account is disabled; session was not issued".into(),
            ));
        }
        if ttl <= chrono::Duration::zero() || ttl > Self::MAX_SESSION_TTL {
            return Err(SeraError::Validation(
                "session ttl must be positive and at most five years".into(),
            ));
        }
        let mut bytes = [0u8; Self::SESSION_TOKEN_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let expires_at = utc_now() + ttl;
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO device_tokens(id, label, token_hash, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                new_id(),
                Self::SESSION_LABEL,
                sha256_hex(&token),
                user_id,
                now_string(),
                to_string(expires_at)
            ],
        )?;
        Ok(token)
    }

    /// Upper bound on live (unredeemed, unexpired) handoff codes.
    pub const MAX_PENDING_HANDOFFS: i64 = 256;

    /// Persist a one-time sign-in handoff: only the SHA-256 hash of the code
    /// is stored, bound to the client's PKCE `challenge` and the signed-in
    /// user. Expired rows are pruned first; at the live-row cap the call
    /// fails closed.
    pub fn create_handoff(
        &self,
        code_hash: &str,
        challenge: &str,
        user_id: &str,
        ttl: chrono::Duration,
    ) -> Result<()> {
        let connection = self.connection()?;
        let transaction = connection.unchecked_transaction()?;
        let now = now_string();
        transaction.execute(
            "DELETE FROM auth_handoffs WHERE expires_at <= ?1",
            params![now],
        )?;
        let live: i64 =
            transaction.query_row("SELECT COUNT(*) FROM auth_handoffs", [], |row| row.get(0))?;
        if live >= Self::MAX_PENDING_HANDOFFS {
            return Err(SeraError::InvalidState(
                "too many sign-in handoffs are pending; try again shortly".into(),
            ));
        }
        transaction.execute(
            "INSERT INTO auth_handoffs(code_hash, challenge, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                code_hash,
                challenge,
                user_id,
                now,
                to_string(utc_now() + ttl)
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Atomically consume a handoff: the row is deleted whether or not it is
    /// still valid, so a code can be tried exactly once. Returns the bound
    /// `(challenge, user_id, unexpired)`; `None` for an unknown code.
    pub fn take_handoff(&self, code_hash: &str) -> Result<Option<(String, String, bool)>> {
        let connection = self.connection()?;
        let transaction = connection.unchecked_transaction()?;
        let row: Option<(String, String, String)> = transaction
            .query_row(
                "SELECT challenge, user_id, expires_at FROM auth_handoffs WHERE code_hash = ?1",
                params![code_hash],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        transaction.execute(
            "DELETE FROM auth_handoffs WHERE code_hash = ?1",
            params![code_hash],
        )?;
        transaction.commit()?;
        Ok(row.map(|(challenge, user_id, expires_at)| {
            (challenge, user_id, parse_datetime(&expires_at) > utc_now())
        }))
    }

    /// Resolve a session token hash to its active user. Fails closed: no
    /// row, a revoked or expired session, or a disabled account all yield
    /// `None` — never another user.
    pub fn session_user(&self, token_hash: &str) -> Result<Option<User>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT u.id, u.provider_subject, u.email, u.display_name, u.role, u.status, u.created_at
                 FROM device_tokens d JOIN users u ON u.id = d.user_id
                 WHERE d.token_hash = ?1
                   AND d.revoked_at IS NULL
                   AND (d.expires_at IS NULL OR d.expires_at > ?2)
                   AND u.status = 'active'",
                params![token_hash, now_string()],
                user_from_row,
            )
            .optional()?)
    }

    /// Revoke a session by token hash. Returns false only when the hash is
    /// unknown; revoking twice stays idempotent.
    pub fn revoke_session(&self, token_hash: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE device_tokens SET revoked_at = COALESCE(revoked_at, ?2) WHERE token_hash = ?1",
            params![token_hash, now_string()],
        )?;
        self.forget_cached_tokens();
        Ok(changed > 0)
    }

    // ---- Per-user credentials and provider grants (multi-user phase 4) ----
    //
    // These methods store and return *sealed* bytes only. Encryption and
    // decryption live in `user_secrets`; nothing here ever sees a plaintext
    // credential, and every method takes the acting user's id.

    /// The acting user's sealed data key, or `None` before the first write.
    pub fn user_key(&self, user_id: &str) -> Result<Option<StoredUserKey>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT wrapped_dek, nonce FROM user_keys WHERE user_id = ?1",
                params![user_id],
                |row| {
                    Ok(StoredUserKey {
                        wrapped_dek: row.get(0)?,
                        nonce: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Insert the acting user's sealed data key. A concurrent insert wins
    /// once: the caller re-reads and uses the stored key (never its own
    /// losing copy), so two racing writes cannot produce two DEKs.
    pub fn put_user_key(&self, user_id: &str, wrapped_dek: &[u8], nonce: &[u8]) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO user_keys(user_id, wrapped_dek, nonce, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id) DO NOTHING",
            params![user_id, wrapped_dek, nonce, now_string()],
        )?;
        Ok(())
    }

    /// The acting user's sealed credential for `provider`.
    pub fn user_credential(
        &self,
        user_id: &str,
        provider: &str,
    ) -> Result<Option<StoredCredential>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT ciphertext, nonce, updated_at FROM user_credentials
                 WHERE user_id = ?1 AND provider = ?2",
                params![user_id, provider],
                |row| {
                    Ok(StoredCredential {
                        ciphertext: row.get(0)?,
                        nonce: row.get(1)?,
                        updated_at: parse_datetime(&row.get::<_, String>(2)?),
                    })
                },
            )
            .optional()?)
    }

    /// Insert or replace the acting user's sealed credential for `provider`.
    pub fn put_user_credential(
        &self,
        user_id: &str,
        provider: &str,
        ciphertext: &[u8],
        nonce: &[u8],
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO user_credentials(user_id, provider, ciphertext, nonce, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id, provider) DO UPDATE SET
                 ciphertext = excluded.ciphertext,
                 nonce = excluded.nonce,
                 updated_at = excluded.updated_at",
            params![user_id, provider, ciphertext, nonce, now_string()],
        )?;
        Ok(())
    }

    /// Delete the acting user's credential for `provider`. Returns false when
    /// the acting user has no such row; another user's row is never touched.
    pub fn delete_user_credential(&self, user_id: &str, provider: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM user_credentials WHERE user_id = ?1 AND provider = ?2",
            params![user_id, provider],
        )?;
        Ok(changed == 1)
    }

    /// The acting user's own credential provider names, sorted. Names only:
    /// no ciphertext, no value.
    pub fn list_user_credential_providers(&self, user_id: &str) -> Result<Vec<String>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT provider FROM user_credentials WHERE user_id = ?1 ORDER BY provider LIMIT 256",
        )?;
        let rows = statement.query_map(params![user_id], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Whether the acting user has their own credential and/or an active
    /// admin grant for `provider`. Row existence only; nothing is decrypted.
    pub fn credential_status(&self, user_id: &str, provider: &str) -> Result<CredentialStatus> {
        let connection = self.connection()?;
        let own: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM user_credentials WHERE user_id = ?1 AND provider = ?2)",
            params![user_id, provider],
            |row| row.get(0),
        )?;
        let granted: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM provider_grants
                           WHERE grantee = ?1 AND provider = ?2 AND revoked_at IS NULL)",
            params![user_id, provider],
            |row| row.get(0),
        )?;
        Ok(CredentialStatus { own, granted })
    }

    /// Record (or re-activate) an admin grant of `provider` to `grantee`.
    ///
    /// The grantor must be the bootstrap admin: the product rule is that only
    /// the admin shares an admin-owned provider, and enforcing it here keeps
    /// the rule true for every caller. A self-grant is rejected.
    pub fn upsert_provider_grant(
        &self,
        grantor: &str,
        grantee: &str,
        provider: &str,
    ) -> Result<ProviderGrant> {
        if grantor == grantee {
            return Err(SeraError::Validation(
                "a provider cannot be granted to its own owner".into(),
            ));
        }
        if grantor != self.admin_user_id()? {
            return Err(SeraError::Forbidden(
                "only the admin can grant a provider".into(),
            ));
        }
        let target = self
            .get_user(grantee)?
            .ok_or_else(|| SeraError::NotFound(format!("user {grantee}")))?;
        if target.status != UserStatus::Active {
            return Err(SeraError::InvalidState(
                "the grantee account is disabled".into(),
            ));
        }
        let created_at = now_string();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO provider_grants(grantor, grantee, provider, created_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(grantor, grantee, provider) DO UPDATE SET
                 created_at = excluded.created_at,
                 revoked_at = NULL",
            params![grantor, grantee, provider, created_at],
        )?;
        Ok(ProviderGrant {
            grantor: grantor.to_owned(),
            grantee: grantee.to_owned(),
            provider: provider.to_owned(),
            created_at: parse_datetime(&created_at),
            revoked_at: None,
        })
    }

    /// Revoke one grant. Returns false when it was already revoked or never
    /// existed; the row is kept for the audit trail.
    pub fn revoke_provider_grant(
        &self,
        grantor: &str,
        grantee: &str,
        provider: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE provider_grants SET revoked_at = ?4
             WHERE grantor = ?1 AND grantee = ?2 AND provider = ?3 AND revoked_at IS NULL",
            params![grantor, grantee, provider, now_string()],
        )?;
        Ok(changed == 1)
    }

    /// The active grantor of `provider` for `grantee`, if the admin granted
    /// it. Used only to resolve a credential and to route rotation back to
    /// the owner; the id never reaches an API response.
    pub fn active_grant_grantor(
        &self,
        grantor: &str,
        grantee: &str,
        provider: &str,
    ) -> Result<Option<String>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT grantor FROM provider_grants
                 WHERE grantor = ?1 AND grantee = ?2 AND provider = ?3 AND revoked_at IS NULL",
                params![grantor, grantee, provider],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Every grant the grantor has ever made, revoked ones included, newest
    /// first. Admin-facing: carries no secret.
    pub fn list_provider_grants(&self, grantor: &str) -> Result<Vec<ProviderGrant>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT grantor, grantee, provider, created_at, revoked_at
             FROM provider_grants WHERE grantor = ?1
             ORDER BY created_at DESC, grantee, provider LIMIT 500",
        )?;
        let rows = statement.query_map(params![grantor], provider_grant_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// The active grants a user holds, sorted by provider. Names only.
    pub fn list_active_grants_for(&self, grantee: &str) -> Result<Vec<ProviderGrant>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT grantor, grantee, provider, created_at, revoked_at
             FROM provider_grants WHERE grantee = ?1 AND revoked_at IS NULL
             ORDER BY provider LIMIT 256",
        )?;
        let rows = statement.query_map(params![grantee], provider_grant_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // ---- Telegram bindings (multi-user phase 4) ----

    /// The active binding for a Telegram (user, chat) pair, if any. An
    /// unbound pair is indistinguishable from a revoked one: both are `None`.
    pub fn telegram_binding(
        &self,
        telegram_user_id: i64,
        telegram_chat_id: i64,
    ) -> Result<Option<TelegramBinding>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT user_id, telegram_user_id, telegram_chat_id, linked_at, revoked_at
                 FROM user_telegram
                 WHERE telegram_user_id = ?1 AND telegram_chat_id = ?2 AND revoked_at IS NULL",
                params![telegram_user_id, telegram_chat_id],
                telegram_binding_from_row,
            )
            .optional()?)
    }

    /// The acting user's active binding, if any.
    pub fn telegram_binding_for_user(&self, user_id: &str) -> Result<Option<TelegramBinding>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT user_id, telegram_user_id, telegram_chat_id, linked_at, revoked_at
                 FROM user_telegram WHERE user_id = ?1 AND revoked_at IS NULL",
                params![user_id],
                telegram_binding_from_row,
            )
            .optional()?)
    }

    /// Bind a Telegram pair to the acting user, replacing their own revoked
    /// row. A pair already bound to another account fails closed.
    pub fn link_telegram(
        &self,
        user_id: &str,
        telegram_user_id: i64,
        telegram_chat_id: i64,
    ) -> Result<TelegramBinding> {
        if telegram_user_id <= 0 || telegram_chat_id == 0 {
            return Err(SeraError::Validation(
                "invalid Telegram user or chat id".into(),
            ));
        }
        let user = self
            .get_user(user_id)?
            .ok_or_else(|| SeraError::NotFound(format!("user {user_id}")))?;
        if user.status != UserStatus::Active {
            return Err(SeraError::InvalidState(
                "this account is disabled; Telegram was not linked".into(),
            ));
        }
        if let Some(existing) = self.telegram_binding(telegram_user_id, telegram_chat_id)?
            && existing.user_id != user_id
        {
            return Err(SeraError::Validation(
                "this Telegram account is already linked to another account".into(),
            ));
        }
        let linked_at = now_string();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO user_telegram(user_id, telegram_user_id, telegram_chat_id, linked_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(user_id) DO UPDATE SET
                 telegram_user_id = excluded.telegram_user_id,
                 telegram_chat_id = excluded.telegram_chat_id,
                 linked_at = excluded.linked_at,
                 revoked_at = NULL",
            params![user_id, telegram_user_id, telegram_chat_id, linked_at],
        )?;
        Ok(TelegramBinding {
            user_id: user_id.to_owned(),
            telegram_user_id,
            telegram_chat_id,
            linked_at: parse_datetime(&linked_at),
            revoked_at: None,
        })
    }

    /// Revoke the acting user's binding. Returns false when none is active.
    pub fn unlink_telegram(&self, user_id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE user_telegram SET revoked_at = ?2
             WHERE user_id = ?1 AND revoked_at IS NULL",
            params![user_id, now_string()],
        )?;
        Ok(changed == 1)
    }

    /// The chat id of the acting user's active binding, if any.
    pub fn telegram_chat_for(&self, user_id: &str) -> Result<Option<i64>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT telegram_chat_id FROM user_telegram
                 WHERE user_id = ?1 AND revoked_at IS NULL",
                params![user_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Store a hashed, single-use Telegram linking code for `user_id`.
    ///
    /// Codes live in `kv` (server-level state, not user data) under
    /// `telegram_link:<sha256>`, so the polling loop and the API share them
    /// without a second in-memory service. Expired codes are pruned here; the
    /// raw code is never stored.
    pub fn put_telegram_link_code(
        &self,
        code_hash: &str,
        user_id: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<()> {
        self.prune_telegram_link_codes()?;
        let value = serde_json::to_string(&TelegramLinkCode {
            user_id: user_id.to_owned(),
            expires_at,
        })?;
        self.kv_set(&telegram_link_key(code_hash), &value)
    }

    /// Consume a Telegram linking code exactly once. Returns the user id, or
    /// `None` for an unknown, expired, or already-used code.
    pub fn take_telegram_link_code(&self, code_hash: &str) -> Result<Option<String>> {
        let key = telegram_link_key(code_hash);
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let value: Option<String> = transaction
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(value) = value else {
            return Ok(None);
        };
        transaction.execute("DELETE FROM kv WHERE key = ?1", params![key])?;
        transaction.commit()?;
        let code: TelegramLinkCode = serde_json::from_str(&value)
            .map_err(|_| SeraError::InvalidState("stored Telegram link code is invalid".into()))?;
        if code.expires_at <= Utc::now() {
            return Ok(None);
        }
        Ok(Some(code.user_id))
    }

    /// Drop expired linking codes. Bounded: a deployment has at most a
    /// handful of pending codes, and the scan never touches user data.
    fn prune_telegram_link_codes(&self) -> Result<()> {
        let connection = self.connection()?;
        let mut statement = connection
            .prepare("SELECT key, value FROM kv WHERE key LIKE 'telegram_link:%' LIMIT 200")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut expired = Vec::new();
        for row in rows {
            let (key, value) = row?;
            match serde_json::from_str::<TelegramLinkCode>(&value) {
                Ok(code) if code.expires_at <= Utc::now() => expired.push(key),
                Ok(_) => {}
                // A malformed row can never be redeemed; drop it.
                Err(_) => expired.push(key),
            }
        }
        for key in expired {
            connection.execute("DELETE FROM kv WHERE key = ?1", params![key])?;
        }
        Ok(())
    }

    /// Append one stored message to the acting user's conversation.
    ///
    /// Fails closed when the conversation id is owned by another user: the
    /// message is never written, and the error is indistinguishable from an
    /// unknown conversation. A conversation id with no row yet is allowed
    /// (lazy creation — `ensure_conversation_accepts_turns` creates it under
    /// the acting user on first use).
    pub fn insert_message(&self, user_id: &str, message: &StoredMessage) -> Result<()> {
        self.guard_conversation_writable(user_id, &message.conversation_id)?;
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO messages(id, conversation_id, turn_id, role, content, name, tool_call_id, created_at, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                message.id,
                message.conversation_id,
                message.turn_id,
                message.role.as_str(),
                message.content,
                message.name,
                message.tool_call_id,
                to_string(message.created_at),
                user_id,
            ],
        )?;
        connection.execute(
            "UPDATE conversations SET updated_at = ?3 WHERE id = ?1 AND user_id = ?2",
            params![
                message.conversation_id,
                user_id,
                to_string(message.created_at)
            ],
        )?;
        Ok(())
    }

    pub fn append_message(
        &self,
        user_id: &str,
        conversation_id: &str,
        turn_id: Option<&str>,
        role: Role,
        content: &str,
    ) -> Result<StoredMessage> {
        self.append_message_named(user_id, conversation_id, turn_id, role, content, None)
    }

    pub fn append_message_named(
        &self,
        user_id: &str,
        conversation_id: &str,
        turn_id: Option<&str>,
        role: Role,
        content: &str,
        name: Option<&str>,
    ) -> Result<StoredMessage> {
        let message = StoredMessage {
            id: new_id(),
            conversation_id: conversation_id.to_owned(),
            turn_id: turn_id.map(str::to_owned),
            role,
            content: content.to_owned(),
            name: name.map(str::to_owned),
            bot: None,
            tool_call_id: None,
            limit_reached: false,
            created_at: utc_now(),
        };
        self.insert_message(user_id, &message)?;
        Ok(message)
    }

    pub fn create_conversation(
        &self,
        user_id: &str,
        id: &str,
        kind: &str,
        parent_id: Option<&str>,
    ) -> Result<()> {
        self.create_conversation_titled(user_id, id, kind, parent_id, None)
    }

    pub fn create_conversation_titled(
        &self,
        user_id: &str,
        id: &str,
        kind: &str,
        parent_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<()> {
        use crate::orchestration::{
            ConversationKind, parse_conversation_scope, validate_conversation_id,
        };
        validate_conversation_id(id)?;
        let scope = parse_conversation_scope(id)?;
        let expected = conversation_kind_str(scope.kind);
        if kind != expected {
            return Err(SeraError::Validation(
                "conversation kind does not match id".into(),
            ));
        }
        if let Some(parent) = parent_id {
            validate_conversation_id(parent)?;
            let parent_row = self.get_conversation(user_id, parent)?;
            let Some(parent_row) = parent_row else {
                return Err(SeraError::NotFound(format!("conversation {parent}")));
            };
            let parent_kind = parse_stored_conversation_kind(&parent_row.kind)?;
            if !matches!(
                (parent_kind, scope.kind),
                (ConversationKind::Section, ConversationKind::Group)
                    | (ConversationKind::Section, ConversationKind::Direct)
                    | (ConversationKind::Section, ConversationKind::Room)
                    | (ConversationKind::Group, ConversationKind::Direct)
                    | (ConversationKind::Group, ConversationKind::Room)
            ) {
                return Err(SeraError::Validation(
                    "invalid conversation parent for kind".into(),
                ));
            }
        } else if matches!(scope.kind, ConversationKind::Group) {
            return Err(SeraError::Validation(
                "group conversations require a section parent".into(),
            ));
        }
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO conversations(id, kind, parent_id, title, user_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![id, kind, parent_id, title, user_id, now_string()],
            )
            .map_err(map_conversation_write)?;
        Ok(())
    }

    pub fn get_conversation(&self, user_id: &str, id: &str) -> Result<Option<StoredConversation>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT c.id, c.kind, c.parent_id, c.title, c.created_at, c.updated_at,
                        c.archived_at,
                        (SELECT MAX(m.created_at) FROM messages m
                          WHERE m.conversation_id = c.id AND m.user_id = ?2),
                        (SELECT COUNT(*) FROM messages m
                          WHERE m.conversation_id = c.id AND m.user_id = ?2
                           AND m.role = 'assistant'
                           AND (c.last_read_rowid IS NULL OR m.rowid > c.last_read_rowid)),
                        c.branched_from,
                        (SELECT COUNT(*) FROM conversations b
                          WHERE b.user_id = ?2
                            AND substr(b.branched_from, 1, length(c.id) + 1) = c.id || ':')
                 FROM conversations c WHERE c.id = ?1 AND c.user_id = ?2",
                params![id, user_id],
                conversation_from_row,
            )
            .optional()
            .map_err(SeraError::from)
    }

    pub fn list_conversations(
        &self,
        user_id: &str,
        limit: usize,
        before: Option<(DateTime<Utc>, &str)>,
        include_archived: bool,
    ) -> Result<Vec<StoredConversation>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT c.id, c.kind, c.parent_id, c.title, c.created_at, c.updated_at,
                    c.archived_at,
                    (SELECT MAX(m.created_at) FROM messages m
                      WHERE m.conversation_id = c.id AND m.user_id = ?2),
                    (SELECT COUNT(*) FROM messages m
                      WHERE m.conversation_id = c.id AND m.user_id = ?2
                       AND m.role = 'assistant'
                       AND (c.last_read_rowid IS NULL OR m.rowid > c.last_read_rowid)),
                    c.branched_from,
                    (SELECT COUNT(*) FROM conversations b
                      WHERE b.user_id = ?2
                        AND substr(b.branched_from, 1, length(c.id) + 1) = c.id || ':')
             FROM conversations c
             WHERE c.user_id = ?2
               AND (?4 = 1 OR c.archived_at IS NULL)
               AND (?5 IS NULL OR c.updated_at < ?5 OR (c.updated_at = ?5 AND c.id < ?6))
             ORDER BY c.updated_at DESC, c.id DESC
             LIMIT ?1",
        )?;
        let cursor = before.as_ref().map(|(at, _)| to_string(*at));
        let cursor_id = before.as_ref().map(|(_, id)| *id);
        let rows = statement.query_map(
            params![
                limit.clamp(1, 200) as i64,
                user_id,
                user_id,
                include_archived as i64,
                cursor,
                cursor_id
            ],
            conversation_from_row,
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// The newest user or assistant message of each listed conversation, as
    /// `(role, content)` keyed by conversation id. Only the acting user's rows
    /// are read; tool and system messages never preview.
    pub fn last_message_previews(
        &self,
        user_id: &str,
        conversation_ids: &[&str],
    ) -> Result<std::collections::HashMap<String, (String, String)>> {
        let mut previews = std::collections::HashMap::new();
        if conversation_ids.is_empty() {
            return Ok(previews);
        }
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT m.role, m.content FROM messages m
             WHERE m.conversation_id = ?1 AND m.user_id = ?2
               AND m.role IN ('user', 'assistant')
             ORDER BY m.rowid DESC LIMIT 1",
        )?;
        for id in conversation_ids {
            let row = statement
                .query_row(params![id, user_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .optional()?;
            if let Some(row) = row {
                previews.insert((*id).to_owned(), row);
            }
        }
        Ok(previews)
    }

    /// Returns false when the conversation does not exist or belongs to
    /// another user; the two cases are indistinguishable to the caller.
    pub fn rename_conversation(&self, user_id: &str, id: &str, title: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE conversations SET title = ?3, updated_at = ?4 WHERE id = ?1 AND user_id = ?2",
            params![id, user_id, title, now_string()],
        )?;
        Ok(changed == 1)
    }

    /// The acting user opened the conversation: assistant messages up to now
    /// count as read. Returns false when the id is unknown or not theirs.
    pub fn mark_conversation_read(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        // Record the newest message's rowid, not the wall clock: rowids are
        // monotonic, so a message appended immediately after this call is
        // always counted as unread. Timestamp comparison could not promise
        // that (see migrations/0007_conversation_read_rowid.sql).
        let changed = connection.execute(
            "UPDATE conversations
                SET last_read_rowid = (
                    SELECT COALESCE(MAX(m.rowid), 0)
                      FROM messages m
                     WHERE m.conversation_id = ?1 AND m.user_id = ?2
                )
              WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Soft archive: messages are kept. Returns false when the id is unknown
    /// or not the acting user's.
    pub fn archive_conversation(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE conversations
                SET archived_at = COALESCE(archived_at, ?3), updated_at = ?3
              WHERE id = ?1 AND user_id = ?2",
            params![id, user_id, now_string()],
        )?;
        Ok(changed == 1)
    }

    pub fn unarchive_conversation(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE conversations SET archived_at = NULL, updated_at = ?3
             WHERE id = ?1 AND user_id = ?2",
            params![id, user_id, now_string()],
        )?;
        Ok(changed == 1)
    }

    /// Reject container conversations; lazily record turn-capable scopes on
    /// first use, under the acting user. A conversation id that already
    /// exists under another user fails closed with an explicit error — the
    /// ids form a global namespace (the primary key), so this is the
    /// cross-user collision path.
    pub fn ensure_conversation_accepts_turns(&self, user_id: &str, id: &str) -> Result<()> {
        use crate::orchestration::{parse_conversation_scope, validate_conversation_id};
        validate_conversation_id(id)?;
        let scope = parse_conversation_scope(id)?;
        if let Some(record) = self.get_conversation(user_id, id)? {
            let kind = parse_stored_conversation_kind(&record.kind)?;
            if !kind.accepts_turns() {
                return Err(SeraError::Validation(
                    "conversation cannot accept turns".into(),
                ));
            }
            return Ok(());
        }
        if self.conversation_exists(id)? {
            return Err(SeraError::InvalidState(
                "conversation id is not available".into(),
            ));
        }
        if !scope.kind.accepts_turns() {
            return Err(SeraError::Validation(
                "conversation cannot accept turns".into(),
            ));
        }
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO conversations(id, kind, parent_id, user_id, created_at, updated_at)
             VALUES (?1, ?2, NULL, ?3, ?4, ?4)
             ON CONFLICT(id) DO NOTHING",
            params![id, conversation_kind_str(scope.kind), user_id, now_string()],
        )?;
        Ok(())
    }

    /// Origin channel (`app` or `telegram`) of the acting user's conversation,
    /// `None` when the user has no such conversation (system and scheduled
    /// ids such as `owner` or `system` are not conversation rows).
    pub fn conversation_origin(&self, user_id: &str, id: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT origin_channel FROM conversations WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Record the channel a conversation was started from. Creates the
    /// conversation lazily (same rules as turns) and only ever changes the
    /// acting user's own row.
    pub fn set_conversation_origin(&self, user_id: &str, id: &str, origin: &str) -> Result<()> {
        if !matches!(origin, "app" | "telegram" | "whatsapp_link") {
            return Err(SeraError::Validation("unknown conversation origin".into()));
        }
        self.ensure_conversation_accepts_turns(user_id, id)?;
        let connection = self.connection()?;
        connection.execute(
            "UPDATE conversations SET origin_channel = ?3 WHERE id = ?1 AND user_id = ?2",
            params![id, user_id, origin],
        )?;
        Ok(())
    }

    /// Whether any user owns this conversation id. A namespace guard, never a
    /// data access path: it answers only "is this id taken", and exists so
    /// lazy creation and cross-user writes can fail closed instead of
    /// silently attributing rows to the wrong account.
    pub fn conversation_exists(&self, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let found = connection
            .query_row(
                "SELECT 1 FROM conversations WHERE id = ?1",
                params![id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Fail closed when the conversation id belongs to another user. Used by
    /// the message/turn writers; answers nothing about other users' content.
    fn guard_conversation_writable(&self, user_id: &str, conversation_id: &str) -> Result<()> {
        let connection = self.connection()?;
        let owner: Option<String> = connection
            .query_row(
                "SELECT user_id FROM conversations WHERE id = ?1",
                params![conversation_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(owner) = owner
            && owner != user_id
        {
            return Err(SeraError::NotFound(format!(
                "conversation {conversation_id}"
            )));
        }
        Ok(())
    }

    /// Team attached to a room conversation, if the acting user's room has
    /// one. Reached only through the user-scoped conversation row.
    pub fn get_conversation_team(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Option<ConversationTeam>> {
        let connection = self.connection()?;
        let row: Option<(String, String, String, String, String)> = connection
            .query_row(
                "SELECT ct.conversation_id, ct.members, ct.mode, ct.rules, ct.updated_at
                 FROM conversation_teams ct
                 JOIN conversations c ON c.id = ct.conversation_id
                 WHERE ct.conversation_id = ?1 AND c.user_id = ?2",
                params![conversation_id, user_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(SeraError::from)?;
        let Some((conversation_id, members, mode, rules, updated_at)) = row else {
            return Ok(None);
        };
        let members: Vec<String> = serde_json::from_str(&members)
            .map_err(|_| SeraError::InvalidState("stored team members are invalid".into()))?;
        Ok(Some(ConversationTeam {
            conversation_id,
            members,
            mode,
            rules,
            updated_at: parse_datetime(&updated_at),
        }))
    }

    /// Attach a team to the acting user's room conversation. The conversation
    /// must exist and belong to the acting user (no implicit creation).
    pub fn set_conversation_team(
        &self,
        user_id: &str,
        conversation_id: &str,
        members: &[String],
        mode: &str,
        rules: &str,
    ) -> Result<()> {
        if self.get_conversation(user_id, conversation_id)?.is_none() {
            return Err(SeraError::NotFound(format!(
                "conversation {conversation_id}"
            )));
        }
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO conversation_teams(conversation_id, members, mode, rules, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(conversation_id) DO UPDATE SET
                 members=excluded.members, mode=excluded.mode, rules=excluded.rules,
                 updated_at=excluded.updated_at",
            params![
                conversation_id,
                serde_json::to_string(members)?,
                mode,
                rules,
                now_string()
            ],
        )?;
        Ok(())
    }

    /// Team messages already queued or posted in one room turn. Counted from the
    /// audit ledger, which is the append-only record of every `team.asked` and
    /// `team.replied` decision. Not user-filtered by design: the audit ledger
    /// is global (the admin's visibility surface) and the root task id is an
    /// unguessable uuidv7 held only by the turn that owns it.
    pub fn count_team_events(&self, root_task_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM audit_log
             WHERE event IN ('team.asked','team.replied')
               AND json_extract(details_json, '$.root_task_id') = ?1",
            params![root_task_id],
            |row| row.get(0),
        )?)
    }

    /// Peer replies one bot already handed to peers in one room turn. Audit
    /// derived, like [`Store::count_team_events`]: the ledger is global and
    /// the root task id identifies the turn, not a user.
    pub fn count_peer_replies(&self, root_task_id: &str, from_bot: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM audit_log
             WHERE event = 'team.replied'
               AND json_extract(details_json, '$.root_task_id') = ?1
               AND json_extract(details_json, '$.from_bot') = ?2",
            params![root_task_id, from_bot],
            |row| row.get(0),
        )?)
    }

    /// Team turns of one room turn that are still queued or running, within
    /// the acting user's rows.
    pub fn count_pending_team_tasks(&self, user_id: &str, root_task_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM tasks
             WHERE user_id = ?1
               AND status IN ('queued','running','awaiting_approval','waiting_model')
               AND json_extract(payload_json, '$.team.root_task_id') = ?2",
            params![user_id, root_task_id],
            |row| row.get(0),
        )?)
    }

    pub fn list_messages(
        &self,
        user_id: &str,
        conversation_id: &str,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, conversation_id, turn_id, role, content, name, tool_call_id, created_at
             FROM messages
             WHERE conversation_id = ?1 AND user_id = ?2
             ORDER BY created_at DESC, rowid DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![conversation_id, user_id, limit as i64], |row| {
            Ok(StoredMessage {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                turn_id: row.get(2)?,
                role: parse_role(&row.get::<_, String>(3)?),
                content: row.get(4)?,
                name: row.get(5)?,
                bot: None,
                tool_call_id: row.get(6)?,
                limit_reached: false,
                created_at: parse_datetime(&row.get::<_, String>(7)?),
            })
        })?;
        let mut messages = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// 0.74.39: the message must belong to the acting user's conversation.
    fn message_owned(
        &self,
        user_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT 1 FROM messages m JOIN conversations c ON c.id = m.conversation_id
                  WHERE m.id = ?1 AND m.conversation_id = ?2 AND m.user_id = ?3 AND c.user_id = ?3",
                params![message_id, conversation_id, user_id],
                |_| Ok(true),
            )
            .optional()?
            .is_some())
    }

    /// 0.74.39: pin a message inside one of the user's conversations. Returns
    /// false when it was already pinned.
    pub fn pin_message(
        &self,
        user_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<bool> {
        if !self.message_owned(user_id, conversation_id, message_id)? {
            return Err(SeraError::NotFound(
                "message not found in this conversation".into(),
            ));
        }
        let connection = self.connection()?;
        let changed = connection.execute(
            "INSERT OR IGNORE INTO pinned_messages(user_id, conversation_id, message_id, pinned_at)
              VALUES (?1, ?2, ?3, ?4)",
            params![user_id, conversation_id, message_id, now_string()],
        )? > 0;
        Ok(changed)
    }

    /// 0.74.39: unpin. Returns false when it was not pinned.
    pub fn unpin_message(
        &self,
        user_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        Ok(connection.execute(
            "DELETE FROM pinned_messages WHERE user_id = ?1 AND conversation_id = ?2 AND message_id = ?3",
            params![user_id, conversation_id, message_id],
        )? > 0)
    }

    /// 0.74.39: the pinned messages of one conversation, oldest pin first,
    /// with the message content.
    pub fn list_pinned_messages(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Vec<StoredMessage>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT m.id, m.conversation_id, m.turn_id, m.role, m.content, m.name, m.tool_call_id, m.created_at
              FROM pinned_messages p JOIN messages m ON m.id = p.message_id
              WHERE p.user_id = ?1 AND p.conversation_id = ?2 AND m.user_id = ?1
              ORDER BY p.pinned_at, m.rowid",
        )?;
        let rows = statement.query_map(params![user_id, conversation_id], |row| {
            Ok(StoredMessage {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                turn_id: row.get(2)?,
                role: parse_role(&row.get::<_, String>(3)?),
                content: row.get(4)?,
                name: row.get(5)?,
                bot: None,
                tool_call_id: row.get(6)?,
                limit_reached: false,
                created_at: parse_datetime(&row.get::<_, String>(7)?),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// 0.74.39: branch — a new conversation of the user that remembers which
    /// message of which conversation it started from, copies messages up through
    /// `message_id` (plus `conversation_artifacts` links), and preserves any
    /// `bot_chats` specialist binding.
    pub fn branch_conversation(
        &self,
        user_id: &str,
        new_conv_id: &str,
        kind: &str,
        title: Option<&str>,
        from_conversation: &str,
        message_id: &str,
    ) -> Result<()> {
        let scope = crate::orchestration::parse_conversation_scope(new_conv_id)?;
        let expected = conversation_kind_str(scope.kind);
        if kind != expected {
            return Err(SeraError::Validation(
                "conversation kind does not match id".into(),
            ));
        }
        let branched_from = format!("{from_conversation}:{message_id}");
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let target: Option<(i64, String)> = tx
            .query_row(
                "SELECT rowid, created_at FROM messages
                 WHERE user_id = ?1 AND conversation_id = ?2 AND id = ?3",
                params![user_id, from_conversation, message_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((target_rowid, target_created_at)) = target else {
            return Err(SeraError::NotFound(
                "message not found in this conversation".into(),
            ));
        };
        let now = now_string();
        tx.execute(
            "INSERT INTO conversations(id, kind, parent_id, title, user_id, created_at, updated_at, branched_from)
              VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?5, ?6)",
            params![new_conv_id, kind, title, user_id, now, branched_from],
        )
        .map_err(map_conversation_write)?;

        type ParentMsgRow = (String, String, Option<String>, Option<String>, String);
        let parent_messages: Vec<ParentMsgRow> = {
            let mut stmt = tx.prepare(
                "SELECT role, content, name, tool_call_id, created_at
                 FROM messages
                 WHERE user_id = ?1 AND conversation_id = ?2 AND rowid <= ?3
                 ORDER BY rowid ASC",
            )?;
            let rows =
                stmt.query_map(params![user_id, from_conversation, target_rowid], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        for (role, content, name, tool_call_id, created_at) in parent_messages {
            tx.execute(
                "INSERT INTO messages(id, conversation_id, turn_id, role, content, name, tool_call_id, created_at, user_id)
                 VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![new_id(), new_conv_id, role, content, name, tool_call_id, created_at, user_id],
            )?;
        }

        tx.execute(
            "INSERT INTO conversation_artifacts
                 (hash, conversation_id, user_id, turn_id, tool, filename, title, created_at)
             SELECT hash, ?1, user_id, NULL, tool, filename, title, created_at
             FROM conversation_artifacts
             WHERE user_id = ?2 AND conversation_id = ?3 AND created_at <= ?4
             ON CONFLICT(hash, conversation_id, user_id) DO NOTHING",
            params![new_conv_id, user_id, from_conversation, target_created_at],
        )?;

        if let Some(bot_id) = tx
            .query_row(
                "SELECT bot_id FROM bot_chats WHERE conversation_id = ?1 AND user_id = ?2",
                params![from_conversation, user_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            tx.execute(
                "INSERT OR IGNORE INTO bot_chats(conversation_id, user_id, bot_id, carried_from, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![new_conv_id, user_id, bot_id, from_conversation, now],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Record an artifact produced by a tool inside the acting user's
    /// conversation.
    ///
    /// The gateway `actions` table only holds tools that asked for approval, so
    /// a document built by a non-external tool would otherwise never appear in
    /// the owner's library. This row is written for every tool that returns an
    /// artifact hash, and the listing below unions both sources. The row is
    /// scoped to the acting user, so one member's library never sees another's.
    #[allow(clippy::too_many_arguments)]
    pub fn record_conversation_artifact(
        &self,
        user_id: &str,
        conversation_id: &str,
        turn_id: Option<&str>,
        tool: &str,
        hash: &str,
        filename: &str,
        title: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO conversation_artifacts
                 (hash, conversation_id, user_id, turn_id, tool, filename, title, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(hash, conversation_id, user_id) DO UPDATE SET
                 turn_id = excluded.turn_id,
                 tool = excluded.tool,
                 filename = excluded.filename,
                 title = excluded.title,
                 created_at = excluded.created_at",
            params![
                hash,
                conversation_id,
                user_id,
                turn_id,
                tool,
                filename,
                title,
                now_string(),
            ],
        )?;
        Ok(())
    }

    /// Artifacts produced inside the acting user's conversation, newest
    /// first. Joins gateway actions to their turn; the hash may be recorded
    /// at approval time or in the execution outcome, so both are checked.
    /// Artifacts recorded by non-approval tools are merged in from
    /// `conversation_artifacts`.
    pub fn list_conversation_artifacts(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Vec<StoredConversationArtifact>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT a.id, a.tool, a.created_at,
                    COALESCE(a.artifact_hash, json_extract(a.outcome_json, '$.artifact_hash'))
             FROM actions a
             JOIN turns t ON t.id = a.turn_id
             WHERE t.conversation_id = ?1 AND t.user_id = ?2
               AND COALESCE(a.artifact_hash, json_extract(a.outcome_json, '$.artifact_hash')) IS NOT NULL
             ORDER BY a.created_at DESC, a.rowid DESC
             LIMIT 100",
        )?;
        let rows = statement.query_map(params![conversation_id, user_id], |row| {
            Ok(StoredConversationArtifact {
                action_id: row.get(0)?,
                tool: row.get(1)?,
                created_at: parse_datetime(&row.get::<_, String>(2)?),
                hash: row.get(3)?,
            })
        })?;
        let mut artifacts = rows.collect::<std::result::Result<Vec<_>, _>>()?;

        let mut statement = connection.prepare(
            "SELECT hash, tool, created_at
             FROM conversation_artifacts
             WHERE conversation_id = ?1 AND user_id = ?2
             ORDER BY created_at DESC
             LIMIT 100",
        )?;
        let rows = statement.query_map(params![conversation_id, user_id], |row| {
            Ok(StoredConversationArtifact {
                action_id: row.get(0)?,
                tool: row.get(1)?,
                created_at: parse_datetime(&row.get::<_, String>(2)?),
                hash: row.get(0)?,
            })
        })?;
        let recorded = rows.collect::<std::result::Result<Vec<_>, _>>()?;

        // An approval row is the better record when both exist: it carries the
        // real action id the console uses. Keep it and add the rest.
        let mut seen = artifacts
            .iter()
            .map(|entry| entry.hash.clone())
            .collect::<std::collections::HashSet<_>>();
        for entry in recorded {
            if seen.insert(entry.hash.clone()) {
                artifacts.push(entry);
            }
        }
        artifacts.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.action_id.cmp(&left.action_id))
        });
        artifacts.truncate(100);
        Ok(artifacts)
    }

    /// Artifacts recorded directly in the acting user's conversation, with
    /// the filename and title the bot needs to name the file (0.27). Scoped
    /// to the acting user, newest first.
    pub fn list_conversation_library(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Vec<ConversationLibraryArtifact>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT hash, tool, filename, title, created_at
              FROM conversation_artifacts
              WHERE conversation_id = ?1 AND user_id = ?2
              ORDER BY created_at DESC, rowid DESC
              LIMIT 100",
        )?;
        let rows = statement.query_map(params![conversation_id, user_id], |row| {
            Ok(ConversationLibraryArtifact {
                hash: row.get(0)?,
                tool: row.get(1)?,
                filename: row.get(2)?,
                title: row.get(3)?,
                created_at: parse_datetime(&row.get::<_, String>(4)?),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// The member's global Library (0.74.8): every artifact recorded in any
    /// of the acting user's conversations (`generated`), plus the member's
    /// own uploads recorded under [`crate::library::LIBRARY_SCOPE`]
    /// (`uploaded`), newest first. Scoped to the acting user, so one member's
    /// library never lists another's files.
    pub fn list_library_items(&self, user_id: &str, limit: usize) -> Result<Vec<LibraryItemRow>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT CASE WHEN a.conversation_id = ?2 THEN 'uploaded' ELSE 'generated' END,
                    a.hash, a.tool, a.filename, a.title, a.conversation_id, c.title, a.created_at
             FROM conversation_artifacts a
             LEFT JOIN conversations c ON c.id = a.conversation_id AND c.user_id = a.user_id
             WHERE a.user_id = ?1
             ORDER BY a.created_at DESC, a.rowid DESC
             LIMIT ?3",
        )?;
        let rows = statement.query_map(
            params![user_id, crate::library::LIBRARY_SCOPE, limit as i64],
            |row| {
                Ok(LibraryItemRow {
                    kind: row.get(0)?,
                    hash: row.get(1)?,
                    tool: row.get(2)?,
                    filename: row.get(3)?,
                    title: row.get(4)?,
                    conversation_id: row.get(5)?,
                    conversation_title: row.get(6)?,
                    created_at: parse_datetime(&row.get::<_, String>(7)?),
                })
            },
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Destinations on the owner's PC that tools wrote to in the acting
    /// user's conversation (`local:<root>/<path>`), newest first (0.27). A
    /// PC write is not an artifact-store file, so the library tool reports the
    /// destination instead of a hash.
    pub fn list_local_file_destinations(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Vec<LocalFileDestination>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT a.tool, a.destination, a.created_at
              FROM actions a
              JOIN turns t ON t.id = a.turn_id
              WHERE t.conversation_id = ?1 AND t.user_id = ?2
                AND a.destination LIKE 'local:%'
              ORDER BY a.created_at DESC, a.rowid DESC
              LIMIT 100",
        )?;
        let rows = statement.query_map(params![conversation_id, user_id], |row| {
            Ok(LocalFileDestination {
                tool: row.get(0)?,
                destination: row.get(1)?,
                created_at: parse_datetime(&row.get::<_, String>(2)?),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn list_visible_messages(
        &self,
        user_id: &str,
        conversation_id: &str,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        self.list_visible_messages_before(user_id, conversation_id, None, limit)
    }

    /// Like `list_visible_messages`, but only rows older than `before` (a
    /// message id of the same user and conversation). An unknown cursor yields
    /// no rows, so a stale "Load earlier" never repeats the newest page.
    pub fn list_visible_messages_before(
        &self,
        user_id: &str,
        conversation_id: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        let connection = self.connection()?;
        let cursor: Option<(String, i64)> = match before {
            Some(id) => {
                let found = connection
                    .query_row(
                        "SELECT created_at, rowid FROM messages
                         WHERE id = ?1 AND conversation_id = ?2 AND user_id = ?3",
                        params![id, conversation_id, user_id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                    )
                    .optional()?;
                match found {
                    Some(found) => Some(found),
                    None => return Ok(Vec::new()),
                }
            }
            None => None,
        };
        let mut statement = connection.prepare(
            "SELECT m.id, m.conversation_id, m.turn_id, m.role, m.content, m.name,
                    m.created_at, t.bot, t.status
             FROM messages m LEFT JOIN turns t ON t.id = m.turn_id
             WHERE m.conversation_id = ?1 AND m.user_id = ?2 AND m.role IN ('user', 'assistant')
               AND (?4 IS NULL OR (m.created_at, m.rowid) < (?4, ?5))
             ORDER BY m.created_at DESC, m.rowid DESC LIMIT ?3",
        )?;
        let (cursor_at, cursor_rowid) = match &cursor {
            Some((at, rowid)) => (Some(at.clone()), *rowid),
            None => (None, 0),
        };
        let rows = statement.query_map(
            params![
                conversation_id,
                user_id,
                limit.clamp(1, 201) as i64,
                cursor_at,
                cursor_rowid
            ],
            |row| {
                Ok(StoredMessage {
                    id: row.get(0)?,
                    conversation_id: row.get(1)?,
                    turn_id: row.get(2)?,
                    role: parse_role(&row.get::<_, String>(3)?),
                    content: row.get(4)?,
                    name: row.get(5)?,
                    bot: row.get(7)?,
                    tool_call_id: None,
                    limit_reached: row.get::<_, Option<String>>(8)?.as_deref()
                        == Some(crate::runtime::LIMIT_REACHED_STATUS),
                    created_at: parse_datetime(&row.get::<_, String>(6)?),
                })
            },
        )?;
        let mut messages = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// Full-text search across the acting user's visible messages (`user` and
    /// `assistant`) via `messages_fts` (BM25 ranked, with safe `LIKE` fallback
    /// for punctuation/short tokens) and conversation titles, deduplicated to
    /// the newest match per conversation.
    pub fn search_conversations(
        &self,
        user_id: &str,
        query: &str,
        bot: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>> {
        let trimmed = query.trim();
        if trimmed.chars().count() < 2 {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 50);
        let bot_filter = bot.map(str::trim).filter(|value| !value.is_empty());
        let pattern = format!("%{}%", escape_like_pattern(&trimmed.to_lowercase()));
        let fts_tokens = fts_query_tokens(trimmed);
        let has_special = trimmed
            .chars()
            .any(|c| !c.is_alphanumeric() && !c.is_whitespace());
        let fts_expr = if fts_tokens.is_empty() {
            None
        } else {
            Some(
                fts_tokens
                    .iter()
                    .map(|t| format!("\"{t}\""))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        let connection = self.connection()?;
        let sql = if fts_expr.is_some() {
            let special_clause = if has_special {
                "AND LOWER(m.content) LIKE ?2 ESCAPE '\\'"
            } else {
                ""
            };
            format!(
                "WITH matched AS (
                    SELECT
                        c.id AS conversation_id,
                        COALESCE(c.title, '') AS title,
                        COALESCE(
                            bc.bot_id,
                            (SELECT t2.bot FROM turns t2
                              WHERE t2.conversation_id = c.id AND t2.user_id = ?1
                              ORDER BY t2.created_at DESC, t2.rowid DESC LIMIT 1),
                            CASE
                                WHEN c.id LIKE 'dir:%' AND c.id NOT LIKE 'dir:chat-%' THEN substr(c.id, 5)
                                ELSE ''
                            END
                        ) AS resolved_bot,
                        m.id AS message_id,
                        m.role AS role,
                        m.content AS content,
                        m.created_at AS sort_at,
                        m.rowid AS sort_rowid,
                        1 AS source_rank,
                        1 AS content_hit,
                        bm25(messages_fts) AS bm25_score
                    FROM messages_fts
                    JOIN messages m ON m.rowid = messages_fts.rowid
                    JOIN conversations c ON c.id = m.conversation_id
                    LEFT JOIN bot_chats bc ON bc.conversation_id = c.id AND bc.user_id = ?1
                    WHERE messages_fts MATCH ?5
                      AND c.user_id = ?1
                      AND m.user_id = ?1
                      AND m.role IN ('user', 'assistant')
                      {special_clause}
                    UNION ALL
                    SELECT
                        c.id AS conversation_id,
                        COALESCE(c.title, '') AS title,
                        COALESCE(
                            bc.bot_id,
                            (SELECT t2.bot FROM turns t2
                              WHERE t2.conversation_id = c.id AND t2.user_id = ?1
                              ORDER BY t2.created_at DESC, t2.rowid DESC LIMIT 1),
                            CASE
                                WHEN c.id LIKE 'dir:%' AND c.id NOT LIKE 'dir:chat-%' THEN substr(c.id, 5)
                                ELSE ''
                            END
                        ) AS resolved_bot,
                        '' AS message_id,
                        '' AS role,
                        '' AS content,
                        COALESCE(c.updated_at, c.created_at) AS sort_at,
                        0 AS sort_rowid,
                        0 AS source_rank,
                        0 AS content_hit,
                        0.0 AS bm25_score
                    FROM conversations c
                    LEFT JOIN bot_chats bc ON bc.conversation_id = c.id AND bc.user_id = ?1
                    WHERE c.user_id = ?1
                      AND LOWER(COALESCE(c.title, '')) LIKE ?2 ESCAPE '\\'
                ),
                ranked AS (
                    SELECT
                        conversation_id,
                        title,
                        resolved_bot,
                        message_id,
                        role,
                        content,
                        sort_at,
                        content_hit,
                        bm25_score,
                        ROW_NUMBER() OVER (
                            PARTITION BY conversation_id
                            ORDER BY content_hit DESC, source_rank DESC, sort_at DESC, sort_rowid DESC
                        ) AS rn
                    FROM matched
                    WHERE (?3 IS NULL OR resolved_bot = ?3)
                )
                SELECT conversation_id, resolved_bot, title, message_id, role, content, sort_at, content_hit
                FROM ranked
                WHERE rn = 1
                ORDER BY content_hit DESC, bm25_score ASC, sort_at DESC, conversation_id DESC
                LIMIT ?4"
            )
        } else {
            "WITH matched AS (
                SELECT
                    c.id AS conversation_id,
                    COALESCE(c.title, '') AS title,
                    COALESCE(
                        bc.bot_id,
                        (SELECT t2.bot FROM turns t2
                          WHERE t2.conversation_id = c.id AND t2.user_id = ?1
                          ORDER BY t2.created_at DESC, t2.rowid DESC LIMIT 1),
                        CASE
                            WHEN c.id LIKE 'dir:%' AND c.id NOT LIKE 'dir:chat-%' THEN substr(c.id, 5)
                            ELSE ''
                        END
                    ) AS resolved_bot,
                    m.id AS message_id,
                    m.role AS role,
                    m.content AS content,
                    m.created_at AS sort_at,
                    m.rowid AS sort_rowid,
                    1 AS source_rank,
                    CASE WHEN LOWER(m.content) LIKE ?2 ESCAPE '\\' THEN 1 ELSE 0 END AS content_hit
                FROM messages m
                JOIN conversations c ON c.id = m.conversation_id
                LEFT JOIN bot_chats bc ON bc.conversation_id = c.id AND bc.user_id = ?1
                WHERE c.user_id = ?1
                  AND m.user_id = ?1
                  AND m.role IN ('user', 'assistant')
                  AND (
                      LOWER(m.content) LIKE ?2 ESCAPE '\\'
                      OR LOWER(COALESCE(c.title, '')) LIKE ?2 ESCAPE '\\'
                  )
                UNION ALL
                SELECT
                    c.id AS conversation_id,
                    COALESCE(c.title, '') AS title,
                    COALESCE(
                        bc.bot_id,
                        (SELECT t2.bot FROM turns t2
                          WHERE t2.conversation_id = c.id AND t2.user_id = ?1
                          ORDER BY t2.created_at DESC, t2.rowid DESC LIMIT 1),
                        CASE
                            WHEN c.id LIKE 'dir:%' AND c.id NOT LIKE 'dir:chat-%' THEN substr(c.id, 5)
                            ELSE ''
                        END
                    ) AS resolved_bot,
                    '' AS message_id,
                    '' AS role,
                    '' AS content,
                    COALESCE(c.updated_at, c.created_at) AS sort_at,
                    0 AS sort_rowid,
                    0 AS source_rank,
                    0 AS content_hit
                FROM conversations c
                LEFT JOIN bot_chats bc ON bc.conversation_id = c.id AND bc.user_id = ?1
                WHERE c.user_id = ?1
                  AND LOWER(COALESCE(c.title, '')) LIKE ?2 ESCAPE '\\'
                  AND NOT EXISTS (
                      SELECT 1 FROM messages m2
                       WHERE m2.conversation_id = c.id
                         AND m2.user_id = ?1
                         AND m2.role IN ('user', 'assistant')
                  )
            ),
            ranked AS (
                SELECT
                    conversation_id,
                    title,
                    resolved_bot,
                    message_id,
                    role,
                    content,
                    sort_at,
                    content_hit,
                    ROW_NUMBER() OVER (
                        PARTITION BY conversation_id
                        ORDER BY content_hit DESC, source_rank DESC, sort_at DESC, sort_rowid DESC
                    ) AS rn
                FROM matched
                WHERE (?3 IS NULL OR resolved_bot = ?3)
            )
            SELECT conversation_id, resolved_bot, title, message_id, role, content, sort_at, content_hit
            FROM ranked
            WHERE rn = 1
            ORDER BY sort_at DESC, conversation_id DESC
            LIMIT ?4".to_owned()
        };
        let mut statement = connection.prepare(&sql)?;
        let map_row = |row: &Row<'_>| -> rusqlite::Result<ConversationSearchHit> {
            let conversation_id: String = row.get(0)?;
            let bot: String = row.get(1)?;
            let title: String = row.get(2)?;
            let message_id: String = row.get(3)?;
            let role: String = row.get(4)?;
            let content: String = row.get(5)?;
            let created_at: String = row.get(6)?;
            let content_hit: i64 = row.get(7)?;
            let snippet_source = if content_hit != 0 || !content.is_empty() {
                content.as_str()
            } else {
                title.as_str()
            };
            let snippet = build_search_snippet(snippet_source, trimmed);
            Ok(ConversationSearchHit {
                conversation_id,
                bot,
                title,
                message_id,
                role,
                snippet,
                created_at,
            })
        };
        let rows = if let Some(ref fts) = fts_expr {
            statement
                .query_map(
                    params![user_id, pattern, bot_filter, limit as i64, fts],
                    map_row,
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            statement
                .query_map(params![user_id, pattern, bot_filter, limit as i64], map_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        Ok(rows)
    }

    /// History for the model: the newest `limit` messages, further trimmed
    /// from the oldest end until their content fits `max_chars` (the newest
    /// message always survives). System messages are dropped: the turn builds
    /// its own prompt. `Tool` messages without a valid `tool_call_id` or
    /// without a preceding `Assistant` message declaring that `tool_call_id`
    /// are also dropped so crashed/orphaned tool rows cannot poison future turns.
    pub fn history_for_llm(
        &self,
        user_id: &str,
        conversation_id: &str,
        limit: usize,
        max_chars: usize,
    ) -> Result<Vec<LlmMessage>> {
        let raw_messages: Vec<LlmMessage> = self
            .list_messages(user_id, conversation_id, limit)?
            .into_iter()
            .filter(|message| message.role != Role::System)
            .map(|message| LlmMessage {
                role: message.role,
                content: Some(message.content),
                tool_calls: Vec::new(),
                tool_call_id: message.tool_call_id,
                name: message.name,
                is_error: false,
                images: Vec::new(),
            })
            .collect();
        let mut messages = sanitize_llm_history(raw_messages);
        let mut total: usize = messages
            .iter()
            .map(|message| message.content.as_deref().map_or(0, str::len))
            .sum();
        while messages.len() > 1 && total > max_chars {
            if let Some(dropped) = messages.first() {
                total = total.saturating_sub(dropped.content.as_deref().map_or(0, str::len));
            }
            messages.remove(0);
        }
        Ok(sanitize_llm_history(messages))
    }

    /// The id of the newest stored message in this conversation with this
    /// role and exact content, if one exists. The compaction boundary is
    /// resolved through it, never copied from a previous summary.
    pub fn find_message_id(
        &self,
        user_id: &str,
        conversation_id: &str,
        role: &str,
        content: &str,
    ) -> Result<Option<String>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id FROM messages
                 WHERE user_id = ?1 AND conversation_id = ?2 AND role = ?3 AND content = ?4
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![user_id, conversation_id, role, content],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(SeraError::from)
    }

    /// Record the turn of the acting user's task in the acting user's
    /// conversation. The task and the conversation must both belong to the
    /// acting user; a mismatch fails closed with NotFound.
    pub fn create_turn(
        &self,
        user_id: &str,
        task_id: &str,
        bot: &str,
        conversation_id: &str,
        state: &Value,
    ) -> Result<Turn> {
        {
            let connection = self.connection()?;
            let task_owned = connection
                .query_row(
                    "SELECT 1 FROM tasks WHERE id = ?1 AND user_id = ?2",
                    params![task_id, user_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?;
            if task_owned.is_none() {
                return Err(SeraError::NotFound(format!("task {task_id}")));
            }
        }
        self.guard_conversation_writable(user_id, conversation_id)?;
        let turn = Turn {
            id: new_id(),
            task_id: task_id.to_owned(),
            bot: bot.to_owned(),
            conversation_id: conversation_id.to_owned(),
            status: "active".into(),
            state: state.clone(),
            created_at: utc_now(),
            updated_at: utc_now(),
        };
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO turns(id, task_id, bot, conversation_id, status, state_json, created_at, updated_at, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                turn.id,
                turn.task_id,
                turn.bot,
                turn.conversation_id,
                turn.status,
                serde_json::to_string(&turn.state)?,
                to_string(turn.created_at),
                to_string(turn.updated_at),
                user_id,
            ],
        )?;
        Ok(turn)
    }

    pub fn get_turn(&self, user_id: &str, id: &str) -> Result<Turn> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, task_id, bot, conversation_id, status, state_json, created_at, updated_at
                 FROM turns WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                |row| {
                    Ok(Turn {
                        id: row.get(0)?,
                        task_id: row.get(1)?,
                        bot: row.get(2)?,
                        conversation_id: row.get(3)?,
                        status: row.get(4)?,
                        state: serde_json::from_str(&row.get::<_, String>(5)?)
                            .unwrap_or(Value::Null),
                        created_at: parse_datetime(&row.get::<_, String>(6)?),
                        updated_at: parse_datetime(&row.get::<_, String>(7)?),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| SeraError::NotFound(format!("turn {id}")))
    }

    pub fn get_turn_by_task(&self, user_id: &str, task_id: &str) -> Result<Option<Turn>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT id, task_id, bot, conversation_id, status, state_json, created_at, updated_at
                 FROM turns WHERE task_id = ?1 AND user_id = ?2
                 ORDER BY created_at DESC LIMIT 1",
                params![task_id, user_id],
                |row| {
                    Ok(Turn {
                        id: row.get(0)?,
                        task_id: row.get(1)?,
                        bot: row.get(2)?,
                        conversation_id: row.get(3)?,
                        status: row.get(4)?,
                        state: serde_json::from_str(&row.get::<_, String>(5)?)
                            .unwrap_or(Value::Null),
                        created_at: parse_datetime(&row.get::<_, String>(6)?),
                        updated_at: parse_datetime(&row.get::<_, String>(7)?),
                    })
                },
            )
            .optional()?)
    }

    /// Ids of the acting user's turns in this conversation that are still
    /// running. Turns waiting on an approval or already finished are not
    /// returned, and another user's turns never match.
    pub fn running_turn_ids(&self, user_id: &str, conversation_id: &str) -> Result<Vec<String>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id FROM turns
             WHERE user_id = ?1 AND conversation_id = ?2 AND status IN ('active', 'continuing')",
        )?;
        let ids = statement
            .query_map(params![user_id, conversation_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// Ids of the acting user's active turns of one task. Another user's
    /// task never matches.
    pub fn running_turn_ids_for_task(&self, user_id: &str, task_id: &str) -> Result<Vec<String>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id FROM turns
             WHERE user_id = ?1 AND task_id = ?2 AND status IN ('active', 'continuing')",
        )?;
        let ids = statement
            .query_map(params![user_id, task_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// Ids of the acting user's `'running'` tasks in `conversation_id` that do
    /// not yet have a row in `turns`.
    pub fn running_task_ids_without_turn(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Vec<String>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT t.id FROM tasks t
             WHERE t.user_id = ?1
               AND t.kind IN ('turn', 'resume')
               AND t.status = 'running'
               AND NOT EXISTS (SELECT 1 FROM turns u WHERE u.task_id = t.id AND u.user_id = ?1)
               AND (
                   (t.kind = 'turn' AND json_extract(t.payload_json, '$.conversation_id') = ?2)
                   OR (t.kind = 'resume' AND EXISTS (
                       SELECT 1 FROM turns u2
                       WHERE u2.id = json_extract(t.payload_json, '$.turn_id')
                         AND u2.user_id = ?1
                         AND u2.conversation_id = ?2
                   ))
               )",
        )?;
        let ids = statement
            .query_map(params![user_id, conversation_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// Cancel any of the acting user's queued or model-waiting `turn` / `resume`
    /// tasks belonging to `conversation_id`. Returns how many tasks were cancelled.
    pub fn cancel_pending_conversation_tasks(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<usize> {
        let candidates: Vec<(String, String, String, String)> = {
            let connection = self.connection()?;
            let mut statement = connection.prepare(
                "SELECT t.id, t.kind, t.bot, t.payload_json
                 FROM tasks t
                 WHERE t.user_id = ?1
                   AND t.kind IN ('turn', 'resume')
                   AND t.status IN ('queued', 'waiting_model')
                   AND (
                       EXISTS (
                           SELECT 1 FROM turns u
                           WHERE u.task_id = t.id AND u.user_id = ?1 AND u.conversation_id = ?2
                       )
                       OR (t.kind = 'turn' AND json_extract(t.payload_json, '$.conversation_id') = ?2)
                       OR (t.kind = 'resume' AND EXISTS (
                           SELECT 1 FROM turns u2
                           WHERE u2.id = json_extract(t.payload_json, '$.turn_id')
                             AND u2.user_id = ?1
                             AND u2.conversation_id = ?2
                       ))
                   )",
            )?;
            let rows = statement.query_map(params![user_id, conversation_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let mut cancelled = 0usize;
        for (task_id, kind, bot, payload_json) in candidates {
            let changed = {
                let connection = self.connection()?;
                connection.execute(
                    "UPDATE tasks
                     SET status='cancelled', last_error='stopped by owner',
                         lease_until=NULL, worker_id=NULL, updated_at=?1
                     WHERE id=?2 AND user_id=?3 AND status IN ('queued','waiting_model')",
                    params![now_string(), task_id, user_id],
                )?
            };
            if changed != 1 {
                continue;
            }
            cancelled += 1;
            self.finalize_cancelled_pending_turn(
                user_id,
                conversation_id,
                &task_id,
                &kind,
                &bot,
                &payload_json,
            )?;
        }
        Ok(cancelled)
    }

    fn finalize_cancelled_pending_turn(
        &self,
        user_id: &str,
        conversation_id: &str,
        task_id: &str,
        kind: &str,
        bot: &str,
        payload_json: &str,
    ) -> Result<()> {
        let payload: Value = serde_json::from_str(payload_json).unwrap_or(Value::Null);
        if let Some(existing_turn) = self.get_turn_by_task(user_id, task_id)? {
            self.update_turn(user_id, &existing_turn.id, "stopped", &existing_turn.state)?;
            let speaker =
                crate::orchestration::assistant_speaker(conversation_id, &existing_turn.bot, false);
            let _ = self.append_message_named(
                user_id,
                conversation_id,
                Some(&existing_turn.id),
                Role::Assistant,
                "Stopped.",
                speaker,
            );
            let _ = self.record_audit(
                user_id,
                "turn.stopped",
                None,
                Some(task_id),
                None,
                None,
                None,
                Some(&serde_json::json!({"turn_id": existing_turn.id, "pending": true})),
            );
            let _ = self.append_event(
                user_id,
                "turn.completed",
                &serde_json::json!({"turn_id": existing_turn.id, "task_id": task_id, "stopped": true}),
            );
            return Ok(());
        }

        if kind == "turn" {
            let is_owner = payload.get("handoff").is_none_or(Value::is_null)
                && payload.get("team").is_none_or(Value::is_null)
                && payload.get("source").and_then(Value::as_str) != Some("auto_resume_followup");
            if is_owner {
                if let Ok(turn) = self.create_turn(
                    user_id,
                    task_id,
                    bot,
                    conversation_id,
                    &serde_json::json!({}),
                ) {
                    if let Some(text) = payload.get("text").and_then(Value::as_str) {
                        let _ = self.append_message(
                            user_id,
                            conversation_id,
                            Some(&turn.id),
                            Role::User,
                            text,
                        );
                    }
                    if let Some(atts) = payload.get("attachments").and_then(Value::as_array) {
                        let ids: Vec<String> = atts
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        if !ids.is_empty() {
                            let _ = self.attach_chat_attachments_to_turn(user_id, &turn.id, &ids);
                        }
                    }
                    let speaker =
                        crate::orchestration::assistant_speaker(conversation_id, bot, false);
                    let _ = self.append_message_named(
                        user_id,
                        conversation_id,
                        Some(&turn.id),
                        Role::Assistant,
                        "Stopped.",
                        speaker,
                    );
                    let _ = self.update_turn(user_id, &turn.id, "stopped", &serde_json::json!({}));
                    let _ = self.record_audit(
                        user_id,
                        "turn.stopped",
                        None,
                        Some(task_id),
                        None,
                        None,
                        None,
                        Some(&serde_json::json!({"turn_id": turn.id, "queued": true})),
                    );
                    let _ = self.append_event(
                        user_id,
                        "turn.completed",
                        &serde_json::json!({"turn_id": turn.id, "task_id": task_id, "stopped": true}),
                    );
                }
            } else {
                let _ = self.record_audit(
                    user_id,
                    "turn.stopped",
                    None,
                    Some(task_id),
                    None,
                    None,
                    None,
                    Some(&serde_json::json!({"task_id": task_id, "queued": true})),
                );
                let _ = self.append_event(
                    user_id,
                    "turn.completed",
                    &serde_json::json!({"task_id": task_id, "stopped": true}),
                );
            }
            return Ok(());
        }

        if kind == "resume"
            && let Some(tid) = payload.get("turn_id").and_then(Value::as_str)
            && let Ok(turn) = self.get_turn(user_id, tid)
        {
            let _ = self.update_turn(user_id, tid, "stopped", &turn.state);
            let speaker =
                crate::orchestration::assistant_speaker(conversation_id, &turn.bot, false);
            let _ = self.append_message_named(
                user_id,
                conversation_id,
                Some(tid),
                Role::Assistant,
                "Stopped.",
                speaker,
            );
            let _ = self.record_audit(
                user_id,
                "turn.stopped",
                None,
                Some(task_id),
                None,
                None,
                None,
                Some(&serde_json::json!({"turn_id": tid, "pending": true})),
            );
            let _ = self.append_event(
                user_id,
                "turn.completed",
                &serde_json::json!({"turn_id": tid, "task_id": task_id, "stopped": true}),
            );
        }
        Ok(())
    }

    pub fn update_turn(&self, user_id: &str, id: &str, status: &str, state: &Value) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE turns SET status=?1, state_json=?2, updated_at=?3 WHERE id=?4 AND user_id=?5",
            params![
                status,
                serde_json::to_string(state)?,
                now_string(),
                id,
                user_id
            ],
        )?;
        Ok(())
    }

    /// Flip the acting user's turn from `limit_reached` to `continuing`, once.
    /// False when the turn is not in that state (already continued, never
    /// limited, or another user's).
    pub fn begin_turn_continue(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE turns SET status='continuing', updated_at=?1
             WHERE id=?2 AND user_id=?3 AND status=?4",
            params![
                now_string(),
                id,
                user_id,
                crate::runtime::LIMIT_REACHED_STATUS
            ],
        )?;
        Ok(changed == 1)
    }

    /// Undo [`Store::begin_turn_continue`] when the resume could not be queued.
    pub fn restore_turn_limit(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE turns SET status=?4, updated_at=?1
             WHERE id=?2 AND user_id=?3 AND status='continuing'",
            params![
                now_string(),
                id,
                user_id,
                crate::runtime::LIMIT_REACHED_STATUS
            ],
        )?;
        Ok(changed == 1)
    }

    /// The acting user's newest turn in a conversation that stopped at a tool
    /// limit, if it is still the conversation's latest turn.
    pub fn latest_limit_turn_id(
        &self,
        user_id: &str,
        conversation_id: &str,
    ) -> Result<Option<String>> {
        let connection = self.connection()?;
        let row = connection
            .query_row(
                "SELECT id, status FROM turns WHERE user_id=?1 AND conversation_id=?2
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![user_id, conversation_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(row
            .filter(|(_, status)| status == crate::runtime::LIMIT_REACHED_STATUS)
            .map(|(id, _)| id))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_audit(
        &self,
        actor: &str,
        event: &str,
        tool: Option<&str>,
        task_id: Option<&str>,
        approval_id: Option<&str>,
        action_id: Option<&str>,
        policy_version: Option<&str>,
        details: Option<&Value>,
    ) -> Result<i64> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO audit_log(at, actor, event, tool, task_id, approval_id, action_id, policy_version, details_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                now_string(),
                actor,
                event,
                tool,
                task_id,
                approval_id,
                action_id,
                policy_version,
                details.map(serde_json::to_string).transpose()?,
            ],
        )?;
        Ok(connection.last_insert_rowid())
    }

    /// Query audit entries with optional parameterized filters (v0.75.1).
    /// When `filter.scoped_user_id` is `Some`, rows are strictly restricted to
    /// `actor = user_id` (any external `actor` filter is ignored so non-admin
    /// callers can never inspect another user's rows).
    pub fn query_audit(&self, filter: &AuditFilter<'_>) -> Result<Vec<AuditEntry>> {
        use rusqlite::types::Value as SqlValue;

        let mut clauses: Vec<String> = Vec::new();
        let mut args: Vec<SqlValue> = Vec::new();
        let push_arg =
            |clauses: &mut Vec<String>, args: &mut Vec<SqlValue>, clause: &str, val: SqlValue| {
                let idx = args.len() + 1;
                clauses.push(clause.replace("?N", &format!("?{idx}")));
                args.push(val);
            };

        if let Some(uid) = filter.scoped_user_id {
            push_arg(
                &mut clauses,
                &mut args,
                "actor = ?N",
                SqlValue::Text(uid.to_owned()),
            );
        } else if let Some(actor) = filter.actor.map(str::trim).filter(|s| !s.is_empty()) {
            push_arg(
                &mut clauses,
                &mut args,
                "actor = ?N",
                SqlValue::Text(actor.to_owned()),
            );
        }

        if let Some(event) = filter.event.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(prefix) = event.strip_suffix('*') {
                let escaped = prefix
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                push_arg(
                    &mut clauses,
                    &mut args,
                    "LOWER(event) LIKE LOWER(?N) ESCAPE '\\'",
                    SqlValue::Text(format!("{escaped}%")),
                );
            } else {
                push_arg(
                    &mut clauses,
                    &mut args,
                    "event = ?N",
                    SqlValue::Text(event.to_owned()),
                );
            }
        }

        if let Some(tool) = filter.tool.map(str::trim).filter(|s| !s.is_empty()) {
            push_arg(
                &mut clauses,
                &mut args,
                "tool = ?N",
                SqlValue::Text(tool.to_owned()),
            );
        }

        if let Some(since) = filter.since.map(str::trim).filter(|s| !s.is_empty()) {
            push_arg(
                &mut clauses,
                &mut args,
                "at >= ?N",
                SqlValue::Text(since.to_owned()),
            );
        }

        if let Some(q) = filter.q.map(str::trim).filter(|s| !s.is_empty()) {
            let escaped = q
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            push_arg(
                &mut clauses,
                &mut args,
                "(LOWER(event) LIKE LOWER(?N) ESCAPE '\\' OR LOWER(COALESCE(tool, '')) LIKE LOWER(?N) ESCAPE '\\' OR LOWER(actor) LIKE LOWER(?N) ESCAPE '\\' OR LOWER(COALESCE(details_json, '')) LIKE LOWER(?N) ESCAPE '\\')",
                SqlValue::Text(pattern),
            );
        }

        let limit = filter.limit.clamp(1, 2_000) as i64;
        let limit_idx = args.len() + 1;
        args.push(SqlValue::Integer(limit));

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT id, at, actor, event, tool, task_id, approval_id, action_id, policy_version, details_json
             FROM audit_log{where_sql} ORDER BY id DESC LIMIT ?{limit_idx}"
        );
        let connection = self.connection()?;
        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(args.iter()), |row| {
            Ok(AuditEntry {
                id: row.get(0)?,
                at: parse_datetime(&row.get::<_, String>(1)?),
                actor: row.get(2)?,
                event: row.get(3)?,
                tool: row.get(4)?,
                task_id: row.get(5)?,
                approval_id: row.get(6)?,
                action_id: row.get(7)?,
                policy_version: row.get(8)?,
                details: row
                    .get::<_, Option<String>>(9)?
                    .and_then(|value| serde_json::from_str(&value).ok()),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Audit rows are global and append-only; `actor` carries the acting
    /// user's id ("system" for maintenance). Unscoped by design — the audit
    /// ledger is the admin's cross-user visibility surface (spec: "the admin
    /// sees everything in audit, but is not in the approval path").
    pub fn list_audit(&self, limit: usize) -> Result<Vec<AuditEntry>> {
        self.query_audit(&AuditFilter {
            limit,
            ..AuditFilter::default()
        })
    }

    /// The acting user's own audit rows, newest first. Members see only rows
    /// recorded under their id; the admin's cross-user view is
    /// [`Store::list_audit`] (audit-only visibility, never data rows).
    pub fn list_audit_for_user(&self, user_id: &str, limit: usize) -> Result<Vec<AuditEntry>> {
        self.query_audit(&AuditFilter {
            scoped_user_id: Some(user_id),
            limit,
            ..AuditFilter::default()
        })
    }

    /// Conversation that receives scheduled brief and watch notifications for
    /// the acting user: `dir:main` when it is unoccupied or already owned by
    /// `user_id`, otherwise a deterministic user-scoped `dir:main-<16hex>` id.
    pub fn default_scheduled_conversation_id(&self, user_id: &str) -> Result<String> {
        let legacy = "dir:main";
        if self.get_conversation(user_id, legacy)?.is_some() {
            self.ensure_conversation_accepts_turns(user_id, legacy)?;
            return Ok(legacy.to_string());
        }
        let scoped = format!("dir:main-{}", &sha256_hex(user_id)[..16]);
        if self.get_conversation(user_id, &scoped)?.is_some() {
            self.ensure_conversation_accepts_turns(user_id, &scoped)?;
            return Ok(scoped);
        }
        if !self.conversation_exists(legacy)? {
            match self.ensure_conversation_accepts_turns(user_id, legacy) {
                Ok(()) if self.get_conversation(user_id, legacy)?.is_some() => {
                    return Ok(legacy.to_string());
                }
                Ok(()) | Err(SeraError::InvalidState(_)) => {
                    // Another user claimed `dir:main` concurrently.
                }
                Err(other) => return Err(other),
            }
        }
        self.ensure_conversation_accepts_turns(user_id, &scoped)?;
        Ok(scoped)
    }

    /// The acting user's media jobs across all their conversations, newest
    /// activity first.
    pub fn list_media_jobs_for_user(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::media_jobs::MediaJob>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, user_id, conversation_id, bot, provider, kind, external_id, status,
                    artifact_hash, error, created_at, updated_at, deadline
             FROM media_jobs
             WHERE user_id = ?1
             ORDER BY updated_at DESC, rowid DESC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![user_id, limit.clamp(1, 500) as i64], |row| {
            let kind: String = row.get(5)?;
            let status: String = row.get(7)?;
            Ok(crate::media_jobs::MediaJob {
                id: row.get(0)?,
                user_id: row.get(1)?,
                conversation_id: row.get(2)?,
                bot: row.get(3)?,
                provider: row.get(4)?,
                kind: crate::media_jobs::MediaKind::parse(&kind)
                    .unwrap_or(crate::media_jobs::MediaKind::Image),
                external_id: row.get(6)?,
                status: crate::media_jobs::MediaJobStatus::parse(&status)
                    .unwrap_or(crate::media_jobs::MediaJobStatus::Failed),
                artifact_hash: row.get(8)?,
                error: row.get(9)?,
                created_at: parse_datetime(&row.get::<_, String>(10)?),
                updated_at: parse_datetime(&row.get::<_, String>(11)?),
                deadline: parse_datetime(&row.get::<_, String>(12)?),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Whether the acting user owns a routine with this name.
    pub fn routine_exists(&self, user_id: &str, name: &str) -> Result<bool> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT 1 FROM routines WHERE user_id = ?1 AND name = ?2",
                params![user_id, name],
                |_row| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// The acting user's scheduled routines, oldest name first.
    pub fn list_routines(&self, user_id: &str) -> Result<Vec<RoutineRow>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT name, kind, enabled, next_run_at, last_run_for, config_json,
                    consecutive_failures, paused_reason
             FROM routines WHERE user_id = ?1 ORDER BY name ASC",
        )?;
        let rows = statement.query_map(params![user_id], |row| {
            Ok(RoutineRow {
                name: row.get(0)?,
                kind: row.get(1)?,
                enabled: row.get::<_, i64>(2)? != 0,
                next_run_at: row.get(3)?,
                last_run_for: row.get(4)?,
                config: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or(Value::Null),
                consecutive_failures: row.get(6)?,
                paused_reason: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Update optional `label` and `prompt` metadata inside a routine's `config_json`.
    /// Empty strings clear the corresponding field.
    pub fn update_routine_metadata(
        &self,
        user_id: &str,
        name: &str,
        label: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        let existing: Option<String> = connection
            .query_row(
                "SELECT config_json FROM routines WHERE name = ?1 AND user_id = ?2",
                params![name, user_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = existing else {
            return Err(SeraError::NotFound(format!("routine {name}")));
        };
        let mut map = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if let Some(value) = label {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                map.remove("label");
            } else {
                map.insert("label".to_owned(), Value::String(trimmed.to_owned()));
            }
        }
        if let Some(value) = prompt {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                map.remove("prompt");
            } else {
                map.insert("prompt".to_owned(), Value::String(trimmed.to_owned()));
            }
        }
        let updated = Value::Object(map).to_string();
        let now_string = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        connection.execute(
            "UPDATE routines SET config_json = ?1, updated_at = ?2 WHERE name = ?3 AND user_id = ?4",
            params![updated, now_string, name, user_id],
        )?;
        Ok(())
    }

    /// Update optional `label`, `prompt`, and `bot` metadata inside a routine's `config_json`.
    /// Empty strings clear the corresponding field.
    pub fn update_routine_custom_fields(
        &self,
        user_id: &str,
        name: &str,
        label: Option<&str>,
        prompt: Option<&str>,
        bot: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        let existing: Option<String> = connection
            .query_row(
                "SELECT config_json FROM routines WHERE name = ?1 AND user_id = ?2",
                params![name, user_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = existing else {
            return Err(SeraError::NotFound(format!("routine {name}")));
        };
        let mut map = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        for (field, val) in [("label", label), ("prompt", prompt), ("bot", bot)] {
            if let Some(value) = val {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    map.remove(field);
                } else {
                    map.insert(field.to_owned(), Value::String(trimmed.to_owned()));
                }
            }
        }
        let updated = Value::Object(map).to_string();
        let now_string = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        connection.execute(
            "UPDATE routines SET config_json = ?1, updated_at = ?2 WHERE name = ?3 AND user_id = ?4",
            params![updated, now_string, name, user_id],
        )?;
        Ok(())
    }

    /// The latest `source_runs` row per source for the acting user.
    /// Items this user first saw after `since`, newest first. `since` must be
    /// RFC 3339 with milliseconds (the stored format), so text order is time
    /// order. Withdrawn items are left out.
    pub fn items_since(&self, user_id: &str, since: &str, limit: usize) -> Result<Vec<DigestItem>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT source, title, url, first_seen
             FROM opportunities
             WHERE user_id = ?1 AND status <> 'withdrawn' AND first_seen > ?2
             ORDER BY first_seen DESC
             LIMIT ?3",
        )?;
        let rows = statement.query_map(params![user_id, since, limit as i64], |row| {
            Ok(DigestItem {
                source: row.get(0)?,
                title: row.get(1)?,
                url: row.get(2)?,
                first_seen: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn list_source_run_status(&self, user_id: &str) -> Result<Vec<SourceRunStatus>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT sr.source, sr.ok, sr.error, sr.items_seen, sr.started_at, sr.finished_at,
                    COALESCE(sr.not_modified, 0)
             FROM source_runs sr
             WHERE sr.user_id = ?1
               AND sr.started_at = (
                   SELECT MAX(started_at) FROM source_runs
                   WHERE user_id = ?1 AND source = sr.source
               )
             ORDER BY sr.source ASC",
        )?;
        let rows = statement.query_map(params![user_id], |row| {
            Ok(SourceRunStatus {
                source: row.get(0)?,
                ok: row.get::<_, i64>(1)? != 0,
                error: row.get(2)?,
                items_seen: row.get(3)?,
                started_at: row.get(4)?,
                finished_at: row.get(5)?,
                not_modified: row.get::<_, i64>(6)? != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Conversations whose stored plan still has checklist work left.
    pub fn list_active_workflow_plans(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::plans::Plan>> {
        use crate::plans::{Plan, PlanItem};
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT conversation_id, goal, items, updated_at
             FROM conversation_plans WHERE user_id = ?1
             ORDER BY updated_at DESC LIMIT ?2",
        )?;
        let cap = limit.clamp(1, 500) as i64;
        let rows = statement.query_map(params![user_id, cap], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut plans = Vec::new();
        for row in rows {
            let (conversation_id, goal, items, updated_at) = row?;
            let items: Vec<PlanItem> = serde_json::from_str(&items).unwrap_or_default();
            let plan = Plan {
                conversation_id,
                goal,
                items,
                updated_at,
            };
            if !plan.items.is_empty() && !plan.is_complete() {
                plans.push(plan);
            }
        }
        Ok(plans)
    }

    /// Redacted tool and approval audit rows for one conversation, oldest
    /// first. Never selects canonical argument text — only hashes and
    /// destinations joined from `actions`.
    pub fn list_conversation_traces(
        &self,
        user_id: &str,
        conversation_id: &str,
        limit: usize,
    ) -> Result<Vec<ConversationTrace>> {
        let connection = self.connection()?;
        let cap = limit.clamp(1, 500) as i64;
        let mut statement = connection.prepare(
            "SELECT a.id, a.at, a.event, a.tool, a.approval_id, a.action_id, a.details_json,
                    act.canonical_hash, act.destination
             FROM audit_log a
             LEFT JOIN tasks t ON t.id = a.task_id
             LEFT JOIN actions act ON act.id = a.action_id AND act.user_id = ?1
             LEFT JOIN turns tr ON tr.id = act.turn_id AND tr.user_id = ?1
             WHERE (a.event LIKE 'tool.%' OR a.event LIKE 'approval.%')
               AND COALESCE(t.user_id, a.actor) = ?1
               AND COALESCE(
                   json_extract(t.payload_json, '$.conversation_id'),
                   tr.conversation_id,
                   json_extract(a.details_json, '$.conversation_id')
               ) = ?2
             ORDER BY a.id ASC
             LIMIT ?3",
        )?;
        let rows = statement.query_map(params![user_id, conversation_id, cap], |row| {
            let details: Option<Value> = row
                .get::<_, Option<String>>(6)?
                .and_then(|value| serde_json::from_str(&value).ok());
            Ok(ConversationTrace {
                id: row.get(0)?,
                at: row.get(1)?,
                event: row.get(2)?,
                tool: row.get(3)?,
                approval_id: row.get(4)?,
                action_id: row.get(5)?,
                canonical_hash: row.get(7)?,
                destination: row.get(8)?,
                elapsed_ms: details
                    .as_ref()
                    .and_then(|value| value.get("elapsed_ms"))
                    .and_then(Value::as_u64),
                artifact_hash: details.as_ref().and_then(|value| {
                    value
                        .get("artifact_hash")
                        .or_else(|| value.get("sha256"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                }),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Token-usage rollup over the acting user's `model.used` audit rows
    /// since `since`.
    ///
    /// A row counts for the acting user when its task belongs to them, or —
    /// when the row carries no task — when its actor is the acting user.
    /// `bot` attributes rows through the joined task's bot (falling back to a
    /// `bot` field in the audit details, which the current writer does not
    /// set); `conversation_id` filters through the task payload. Rows without
    /// a `usage` object still count as calls with zero tokens. All lists are
    /// capped.
    pub fn usage_rollup(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        bot: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<UsageRollup> {
        self.usage_rollup_for(Some(user_id), since, bot, conversation_id)
    }

    /// Same rollup, but `None` covers every user. Only the admin-gated
    /// `scope=all` endpoint passes `None`; every other caller is scoped.
    pub fn usage_rollup_for(
        &self,
        user_id: Option<&str>,
        since: DateTime<Utc>,
        bot: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<UsageRollup> {
        use rusqlite::types::Value as SqlValue;

        let mut tail = String::new();
        let mut args: Vec<SqlValue> = vec![SqlValue::Text(to_string(since))];
        if let Some(user_id) = user_id {
            tail.push_str(" AND COALESCE(t.user_id, a.actor) = ?");
            args.push(SqlValue::Text(user_id.to_owned()));
        }
        let mut where_clause = format!(
            " FROM audit_log a LEFT JOIN tasks t ON t.id = a.task_id
              WHERE a.event = 'model.used' AND a.at >= ?1{tail}"
        );
        if let Some(bot) = bot {
            where_clause
                .push_str(" AND COALESCE(t.bot, json_extract(a.details_json, '$.bot')) = ?");
            args.push(SqlValue::Text(bot.to_owned()));
        }
        if let Some(conversation_id) = conversation_id {
            where_clause.push_str(
                " AND COALESCE(json_extract(t.payload_json, '$.conversation_id'), json_extract(a.details_json, '$.conversation_id')) = ?",
            );
            args.push(SqlValue::Text(conversation_id.to_owned()));
        }
        let token_sums = "COUNT(*),
            COALESCE(SUM(CAST(json_extract(a.details_json, '$.usage.prompt_tokens') AS INTEGER)), 0),
            COALESCE(SUM(CAST(json_extract(a.details_json, '$.usage.completion_tokens') AS INTEGER)), 0),
            COALESCE(SUM(CAST(json_extract(a.details_json, '$.usage.total_tokens') AS INTEGER)), 0)";

        let connection = self.connection()?;
        let totals = {
            let sql = format!("SELECT {token_sums}{where_clause}");
            connection.query_row(&sql, rusqlite::params_from_iter(args.iter()), |row| {
                Ok(UsageTotals {
                    calls: row.get(0)?,
                    prompt_tokens: row.get(1)?,
                    completion_tokens: row.get(2)?,
                    total_tokens: row.get(3)?,
                })
            })?
        };
        let per_day = {
            let sql = format!(
                "SELECT substr(a.at, 1, 10), {token_sums}{where_clause}
                 GROUP BY substr(a.at, 1, 10) ORDER BY substr(a.at, 1, 10) DESC LIMIT 100"
            );
            let mut statement = connection.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(args.iter()), |row| {
                Ok(UsageDay {
                    day: row.get(0)?,
                    calls: row.get(1)?,
                    prompt_tokens: row.get(2)?,
                    completion_tokens: row.get(3)?,
                    total_tokens: row.get(4)?,
                })
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let per_bot = {
            let sql = format!(
                "SELECT COALESCE(t.bot, json_extract(a.details_json, '$.bot'), 'unknown'), {token_sums}{where_clause}
                 GROUP BY COALESCE(t.bot, json_extract(a.details_json, '$.bot'), 'unknown')
                 ORDER BY COALESCE(t.bot, json_extract(a.details_json, '$.bot'), 'unknown') ASC LIMIT 100"
            );
            let mut statement = connection.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(args.iter()), |row| {
                Ok(UsageBot {
                    bot: row.get(0)?,
                    calls: row.get(1)?,
                    prompt_tokens: row.get(2)?,
                    completion_tokens: row.get(3)?,
                    total_tokens: row.get(4)?,
                })
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let per_model = {
            let sql = format!(
                "SELECT COALESCE(json_extract(a.details_json, '$.provider'), 'unknown'),
                        COALESCE(json_extract(a.details_json, '$.model'), 'unknown'), {token_sums}{where_clause}
                 GROUP BY 1, 2 ORDER BY 6 DESC, 1 ASC, 2 ASC LIMIT 100"
            );
            let mut statement = connection.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(args.iter()), |row| {
                Ok(UsageModel {
                    provider: row.get(0)?,
                    model: row.get(1)?,
                    calls: row.get(2)?,
                    prompt_tokens: row.get(3)?,
                    completion_tokens: row.get(4)?,
                    total_tokens: row.get(5)?,
                })
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let tools = {
            let tool_where = where_clause.replace(
                "a.event = 'model.used'",
                "a.event IN ('tool.completed', 'tool.failed') AND a.tool IS NOT NULL",
            );
            let sql = format!(
                "SELECT a.tool, COALESCE(SUM(a.event = 'tool.completed'), 0),
                        COALESCE(SUM(a.event = 'tool.failed'), 0){tool_where}
                 GROUP BY a.tool ORDER BY 2 + 3 DESC, a.tool ASC LIMIT 100"
            );
            let mut statement = connection.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(args.iter()), |row| {
                Ok(UsageTool {
                    tool: row.get(0)?,
                    completed: row.get(1)?,
                    failed: row.get(2)?,
                })
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        Ok(UsageRollup {
            totals,
            per_day,
            per_bot,
            per_model,
            tools,
        })
    }

    /// Total number of reviewable memories owned by the acting user.
    pub fn count_memories(&self, user_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM memories WHERE user_id = ?1 AND status = 'active'",
            params![user_id],
            |row| row.get(0),
        )?)
    }

    /// Artifacts produced for the acting user by one bot: distinct artifact
    /// hashes on the user's actions whose turn belonged to the bot, plus
    /// `artifact.created` audit rows recorded with the bot as actor (none
    /// today; the gateway actor is a user id or "system").
    pub fn count_bot_artifacts(&self, user_id: &str, bot: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM (
                SELECT a.artifact_hash AS hash
                  FROM actions a JOIN turns t ON t.id = a.turn_id
                 WHERE t.bot = ?2 AND t.user_id = ?1 AND a.artifact_hash IS NOT NULL
                UNION
                SELECT ca.hash
                  FROM conversation_artifacts ca JOIN turns t ON t.id = ca.turn_id
                 WHERE t.bot = ?2 AND t.user_id = ?1
             )",
            params![user_id, bot],
            |row| row.get(0),
        )?)
    }

    /// Append one event to the acting user's event stream.
    pub fn append_event(&self, user_id: &str, kind: &str, payload: &Value) -> Result<i64> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO events(at, kind, payload_json, user_id) VALUES (?1, ?2, ?3, ?4)",
            params![now_string(), kind, serde_json::to_string(payload)?, user_id],
        )?;
        let id = connection.last_insert_rowid();
        drop(connection);
        self.notify_events();
        Ok(id)
    }

    /// Wake every SSE stream waiting for new events. Call after a commit that
    /// inserted into `events`; streams also re-check on a timer, so a missed
    /// call only delays delivery.
    pub(crate) fn notify_events(&self) {
        self.event_notify.notify_waiters();
    }

    /// Handle that completes when `notify_events` runs.
    pub(crate) fn event_notifier(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.event_notify)
    }

    /// Newest event id of the acting user, or 0 when there is none. Fresh
    /// clients resume from here instead of replaying retained history.
    pub fn latest_event_id(&self, user_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM events WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?)
    }

    /// Events of the acting user after `after_id`, oldest first. SSE streams
    /// resolve the cursor per user, so one user's stream never carries
    /// another user's events.
    pub fn events_after(&self, user_id: &str, after_id: i64, limit: usize) -> Result<Vec<Event>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, at, kind, payload_json FROM events
             WHERE id > ?2 AND user_id = ?1 ORDER BY id ASC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![user_id, after_id, limit as i64], |row| {
            Ok(Event {
                id: row.get(0)?,
                at: parse_datetime(&row.get::<_, String>(1)?),
                kind: row.get(2)?,
                payload: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or(Value::Null),
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// `turn.step` and `turn.memory` events for one of the acting user's
    /// conversations, oldest first. Another user's conversation id matches
    /// nothing.
    pub fn conversation_steps(
        &self,
        user_id: &str,
        conversation_id: &str,
        limit: usize,
    ) -> Result<Vec<Event>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, at, kind, payload_json FROM events
             WHERE user_id = ?1 AND kind IN ('turn.step', 'turn.memory')
               AND json_extract(payload_json, '$.conversation_id') = ?2
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![user_id, conversation_id, limit as i64], |row| {
            Ok(Event {
                id: row.get(0)?,
                at: parse_datetime(&row.get::<_, String>(1)?),
                kind: row.get(2)?,
                payload: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or(Value::Null),
            })
        })?;
        let mut events = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        events.reverse();
        Ok(events)
    }

    /// Remember the last secret-free connector test for this user.
    pub fn record_connector_check(
        &self,
        user_id: &str,
        connector_id: &str,
        ok: bool,
        message: &str,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO connector_checks(user_id, connector_id, ok, message, checked_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id, connector_id) DO UPDATE SET
               ok = excluded.ok, message = excluded.message, checked_at = excluded.checked_at",
            params![user_id, connector_id, ok as i64, message, now_string()],
        )?;
        Ok(())
    }

    /// Last connector tests for the acting user: id, ok, message, checked_at.
    pub fn connector_checks(&self, user_id: &str) -> Result<Vec<(String, bool, String, String)>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT connector_id, ok, message, checked_at FROM connector_checks WHERE user_id = ?1",
        )?;
        let rows = statement.query_map(params![user_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Retention sweep over the global event ledger. Cross-user by design:
    /// the retention window (`server.event_retention_days`) is a server
    /// property, and pruning per user would keep expired rows alive forever
    /// for users who never sign in.
    pub fn prune_events(&self, before: DateTime<Utc>) -> Result<usize> {
        let connection = self.connection()?;
        Ok(connection.execute(
            "DELETE FROM events WHERE at < ?1",
            params![to_string(before)],
        )?)
    }

    /// Record one gateway action under the acting user. When a turn id is
    /// given, it must belong to the acting user — a mismatch fails closed
    /// with NotFound, before any row is written.
    #[allow(clippy::too_many_arguments)]
    pub fn create_action(
        &self,
        user_id: &str,
        tool: &str,
        task_id: Option<&str>,
        turn_id: Option<&str>,
        canonical_args: &str,
        canonical_hash: &str,
        destination: Option<&str>,
        artifact_hash: Option<&str>,
        policy_version: &str,
    ) -> Result<Action> {
        if let Some(turn_id) = turn_id {
            let connection = self.connection()?;
            let owned = connection
                .query_row(
                    "SELECT 1 FROM turns WHERE id = ?1 AND user_id = ?2",
                    params![turn_id, user_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?;
            if owned.is_none() {
                return Err(SeraError::NotFound(format!("turn {turn_id}")));
            }
        }
        let action = Action {
            id: new_id(),
            tool: tool.to_owned(),
            task_id: task_id.map(str::to_owned),
            turn_id: turn_id.map(str::to_owned),
            canonical_args: canonical_args.to_owned(),
            canonical_hash: canonical_hash.to_owned(),
            destination: destination.map(str::to_owned),
            artifact_hash: artifact_hash.map(str::to_owned),
            policy_version: policy_version.to_owned(),
            status: "pending_approval".into(),
            outcome: None,
            created_at: utc_now(),
            updated_at: utc_now(),
        };
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO actions(id, tool, task_id, turn_id, canonical_args, canonical_hash, destination, artifact_hash, policy_version, status, outcome_json, created_at, updated_at, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13)",
            params![
                action.id,
                action.tool,
                action.task_id,
                action.turn_id,
                action.canonical_args,
                action.canonical_hash,
                action.destination,
                action.artifact_hash,
                action.policy_version,
                action.status,
                to_string(action.created_at),
                to_string(action.updated_at),
                user_id,
            ],
        )?;
        Ok(action)
    }

    /// The acting user's action by id; another user's action is
    /// indistinguishable from a missing one.
    pub fn get_action(&self, user_id: &str, id: &str) -> Result<Action> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, tool, task_id, turn_id, canonical_args, canonical_hash, destination, artifact_hash, policy_version, status, outcome_json, created_at, updated_at
                 FROM actions WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                |row| {
                    Ok(Action {
                        id: row.get(0)?,
                        tool: row.get(1)?,
                        task_id: row.get(2)?,
                        turn_id: row.get(3)?,
                        canonical_args: row.get(4)?,
                        canonical_hash: row.get(5)?,
                        destination: row.get(6)?,
                        artifact_hash: row.get(7)?,
                        policy_version: row.get(8)?,
                        status: row.get(9)?,
                        outcome: row
                            .get::<_, Option<String>>(10)?
                            .and_then(|value| serde_json::from_str(&value).ok()),
                        created_at: parse_datetime(&row.get::<_, String>(11)?),
                        updated_at: parse_datetime(&row.get::<_, String>(12)?),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| SeraError::NotFound(format!("action {id}")))
    }

    pub fn update_action(
        &self,
        user_id: &str,
        id: &str,
        status: &str,
        outcome: Option<&Value>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE actions SET status=?1, outcome_json=?2, updated_at=?3 WHERE id=?4 AND user_id=?5",
            params![
                status,
                outcome.map(serde_json::to_string).transpose()?,
                now_string(),
                id,
                user_id
            ],
        )?;
        Ok(())
    }

    pub fn transition_action(&self, user_id: &str, id: &str, from: &str, to: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE actions SET status=?1, updated_at=?2 WHERE id=?3 AND status=?4 AND user_id=?5",
            params![to, now_string(), id, from, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Create the approval for one of the acting user's actions. The action
    /// must exist and belong to the acting user; otherwise nothing is
    /// written and the error is indistinguishable from unknown.
    pub fn create_approval(
        &self,
        user_id: &str,
        action_id: &str,
        tool: &str,
        summary: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<Approval> {
        {
            let connection = self.connection()?;
            let owned = connection
                .query_row(
                    "SELECT 1 FROM actions WHERE id = ?1 AND user_id = ?2",
                    params![action_id, user_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?;
            if owned.is_none() {
                return Err(SeraError::NotFound(format!("action {action_id}")));
            }
        }
        let approval = Approval {
            id: new_id(),
            action_id: action_id.to_owned(),
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            state: "pending".into(),
            scope: None,
            expires_at,
            created_at: utc_now(),
            decided_at: None,
            note: None,
        };
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO approvals(id, action_id, tool, summary, state, scope, expires_at, created_at, decided_at, note, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, NULL, NULL, ?8)",
            params![
                approval.id,
                approval.action_id,
                approval.tool,
                approval.summary,
                approval.state,
                to_string(approval.expires_at),
                to_string(approval.created_at),
                user_id,
            ],
        )?;
        Ok(approval)
    }

    /// The acting user's approval by id; another user's approval is
    /// indistinguishable from a missing one.
    pub fn get_approval(&self, user_id: &str, id: &str) -> Result<Approval> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, action_id, tool, summary, state, scope, expires_at, created_at, decided_at, note
                 FROM approvals WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                map_approval,
            )
            .optional()?
            .ok_or_else(|| SeraError::NotFound(format!("approval {id}")))
    }

    /// The acting user's approval for one of their actions, newest first.
    ///
    /// Used by the gateway to re-verify the approval chain before an approved
    /// action is dispatched: an approval recorded under another user is
    /// indistinguishable from a missing one, so the caller fails closed.
    pub fn get_approval_for_action(&self, user_id: &str, action_id: &str) -> Result<Approval> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, action_id, tool, summary, state, scope, expires_at, created_at, decided_at, note
                 FROM approvals WHERE action_id = ?1 AND user_id = ?2
                 ORDER BY created_at DESC LIMIT 1",
                params![action_id, user_id],
                map_approval,
            )
            .optional()?
            .ok_or_else(|| SeraError::NotFound(format!("approval for action {action_id}")))
    }

    /// The acting user's pending approvals, oldest first.
    pub fn list_pending_approvals(&self, user_id: &str, limit: usize) -> Result<Vec<Approval>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, action_id, tool, summary, state, scope, expires_at, created_at, decided_at, note
             FROM approvals WHERE state='pending' AND user_id = ?1
             ORDER BY created_at ASC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![user_id, limit as i64], map_approval)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn transition_approval(
        &self,
        user_id: &str,
        id: &str,
        to: &str,
        scope: Option<&str>,
        note: Option<&str>,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let now = now_string();
        let changed = connection.execute(
            "UPDATE approvals SET state=?1, scope=?2, note=?3, decided_at=?4
             WHERE id=?5 AND user_id=?6 AND state='pending' AND expires_at > ?4",
            params![to, scope, note, now, id, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Expiry cascade over every user's pending approvals. Cross-user by
    /// design: expiry is a time-driven maintenance sweep (an approval past
    /// its expiry is dead regardless of whose it is), and the cascade also
    /// fails the suspended task and turn of the owning user. Returns one
    /// notice per parked turn that expired, so the worker can tell the owner
    /// nothing was sent.
    pub fn expire_approvals(&self) -> Result<Vec<ExpiredApproval>> {
        let connection = self.connection()?;
        let now = now_string();
        let transaction = connection.unchecked_transaction()?;
        let expiring: Vec<ExpiringApprovalRow> = {
            let mut statement = transaction.prepare(
                "SELECT ap.id, ap.action_id, ac.task_id, ac.user_id, ac.turn_id, t.conversation_id
                 FROM approvals ap JOIN actions ac ON ac.id = ap.action_id
                 LEFT JOIN turns t ON t.id = ac.turn_id AND t.status = 'awaiting_approval'
                 WHERE ap.state='pending' AND ap.expires_at <= ?1",
            )?;
            let rows = statement.query_map(params![now], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut notices = Vec::new();
        for (approval_id, action_id, task_id, user_id, turn_id, conversation_id) in &expiring {
            transaction.execute(
                "UPDATE approvals SET state='expired', decided_at=?1 WHERE id=?2 AND state='pending'",
                params![now, approval_id],
            )?;
            transaction.execute(
                "UPDATE actions SET status='expired', updated_at=?1 WHERE id=?2 AND status='pending_approval'",
                params![now, action_id],
            )?;
            if let Some(task_id) = task_id {
                transaction.execute(
                    "UPDATE tasks SET status='failed', last_error='approval expired', lease_until=NULL, worker_id=NULL, updated_at=?1
                     WHERE id=?2 AND status='awaiting_approval'",
                    params![now, task_id],
                )?;
                transaction.execute(
                    "UPDATE turns SET status='approval_expired', updated_at=?1
                     WHERE task_id=?2 AND status='awaiting_approval'",
                    params![now, task_id],
                )?;
            }
            // Every expired approval is reported, whether or not its turn
            // still has a conversation to notify in; the worker only sends
            // the plain-language notice where one exists.
            notices.push(ExpiredApproval {
                user_id: user_id.clone(),
                approval_id: approval_id.clone(),
                task_id: task_id.clone(),
                turn_id: turn_id.clone(),
                conversation_id: conversation_id.clone(),
            });
        }
        transaction.commit()?;
        for notice in &notices {
            if notice.conversation_id.is_none() {
                continue;
            }
            let _ = self.append_event(
                &notice.user_id,
                "approval.expired",
                &serde_json::json!({
                    "approval_id": notice.approval_id,
                    "task_id": notice.task_id,
                    "turn_id": notice.turn_id,
                    "conversation_id": notice.conversation_id,
                }),
            );
        }
        Ok(notices)
    }

    /// Invalidate pending approvals bound to an outdated policy version.
    /// Cross-user by design: the policy blocklist is a global server policy
    /// with one version hash for everyone, so its invalidation semantics
    /// cannot be per-user.
    pub fn invalidate_approvals_for_old_policy(&self, current_policy: &str) -> Result<usize> {
        let connection = self.connection()?;
        Ok(connection.execute(
            "UPDATE approvals SET state='invalidated', decided_at=?1
             WHERE state='pending' AND action_id IN (
               SELECT id FROM actions WHERE policy_version <> ?2
             )",
            params![now_string(), current_policy],
        )?)
    }

    /// Record one standing grant for the acting user. Grants match only
    /// within the granting user's rows.
    pub fn insert_grant(
        &self,
        user_id: &str,
        tool: &str,
        canonical_hash: &str,
        destination: Option<&str>,
        policy_version: &str,
        approval_id: &str,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO standing_grants(id, tool, canonical_hash, destination, policy_version, approval_id, revoked_at, created_at, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8)",
            params![
                new_id(),
                tool,
                canonical_hash,
                destination,
                policy_version,
                approval_id,
                now_string(),
                user_id
            ],
        )?;
        Ok(())
    }

    /// Whether the acting user holds an unrevoked standing grant for this
    /// exact tool, canonical hash and destination under the current policy
    /// version. Another user's grant never matches.
    pub fn matching_grant(
        &self,
        user_id: &str,
        tool: &str,
        canonical_hash: &str,
        destination: Option<&str>,
        policy_version: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM standing_grants
             WHERE user_id=?5 AND tool=?1 AND canonical_hash=?2 AND policy_version=?3 AND revoked_at IS NULL
               AND ((destination IS NULL AND ?4 IS NULL) OR destination = ?4)",
            params![tool, canonical_hash, policy_version, destination, user_id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Revoke the acting user's standing grants. Never touches another
    /// user's grants: revocation is a per-owner control.
    pub fn revoke_grants(&self, user_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        Ok(connection.execute(
            "UPDATE standing_grants SET revoked_at=?2 WHERE revoked_at IS NULL AND user_id = ?1",
            params![user_id, now_string()],
        )?)
    }

    /// Active and revoked standing grants for the acting user, newest first.
    pub fn list_standing_grants(&self, user_id: &str, limit: usize) -> Result<Vec<StandingGrant>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, tool, canonical_hash, destination, policy_version, approval_id, revoked_at, created_at
             FROM standing_grants WHERE user_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![user_id, limit as i64], |row| {
            Ok(StandingGrant {
                id: row.get(0)?,
                tool: row.get(1)?,
                canonical_hash: row.get(2)?,
                destination: row.get(3)?,
                policy_version: row.get(4)?,
                approval_id: row.get(5)?,
                revoked_at: row
                    .get::<_, Option<String>>(6)?
                    .as_deref()
                    .map(parse_datetime),
                created_at: parse_datetime(&row.get::<_, String>(7)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Revoke one standing grant for the acting user. The bool is true when
    /// this call transitioned the row from active to revoked.
    pub fn revoke_standing_grant(
        &self,
        user_id: &str,
        grant_id: &str,
    ) -> Result<Option<(StandingGrant, bool)>> {
        let connection = self.connection()?;
        let grant = connection
            .query_row(
                "SELECT id, tool, canonical_hash, destination, policy_version, approval_id, revoked_at, created_at
                 FROM standing_grants WHERE id = ?1 AND user_id = ?2",
                params![grant_id, user_id],
                |row| {
                    Ok(StandingGrant {
                        id: row.get(0)?,
                        tool: row.get(1)?,
                        canonical_hash: row.get(2)?,
                        destination: row.get(3)?,
                        policy_version: row.get(4)?,
                        approval_id: row.get(5)?,
                        revoked_at: row
                            .get::<_, Option<String>>(6)?
                            .as_deref()
                            .map(parse_datetime),
                        created_at: parse_datetime(&row.get::<_, String>(7)?),
                    })
                },
            )
            .optional()?;
        let Some(grant) = grant else {
            return Ok(None);
        };
        if grant.revoked_at.is_some() {
            return Ok(Some((grant, false)));
        }
        let now = now_string();
        let changed = connection.execute(
            "UPDATE standing_grants SET revoked_at = ?1 WHERE id = ?2 AND user_id = ?3 AND revoked_at IS NULL",
            params![now, grant_id, user_id],
        )?;
        if changed == 0 {
            return Ok(Some((grant, false)));
        }
        Ok(Some((
            StandingGrant {
                revoked_at: Some(parse_datetime(&now)),
                ..grant
            },
            true,
        )))
    }

    pub fn record_telegram_update(&self, update_id: i64) -> Result<bool> {
        let connection = self.connection()?;
        let inserted = connection.execute(
            "INSERT OR IGNORE INTO telegram_updates(update_id, received_at) VALUES (?1, ?2)",
            params![update_id, now_string()],
        )?;
        Ok(inserted == 1)
    }

    /// Claim the next runnable task for a worker with no per-user limits.
    /// Cross-user by design: the worker pool is shared; a task runs under its
    /// owning user (returned on the task), regardless of which worker claims
    /// it. The worker uses [`Store::claim_task_with`].
    pub fn claim_task(&self, worker_id: &str, lease_secs: u64) -> Result<Option<Task>> {
        self.claim_task_with(worker_id, lease_secs, ClaimLimits::UNLIMITED)
    }

    /// Claim the next runnable task under the fairness limits (0.50). Within a
    /// priority an owner turn goes before a subagent turn, then the user with
    /// the fewest running tasks goes first (a round robin across users), then
    /// the oldest. A user already at `max_turns_per_user` running owner turns,
    /// or `max_active_children` running subagent turns, is skipped, so one
    /// user's fan-out can never fill every worker slot.
    pub fn claim_task_with(
        &self,
        worker_id: &str,
        lease_secs: u64,
        limits: ClaimLimits,
    ) -> Result<Option<Task>> {
        let connection = self.connection()?;
        let now = utc_now();
        let lease_until = now + chrono::Duration::seconds(lease_secs as i64);
        let cap = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
        let transaction = connection.unchecked_transaction()?;
        let task = transaction
            .query_row(
                "UPDATE tasks SET status='running', worker_id=?1, lease_until=?2,
                    fencing_token=fencing_token+1, attempts=attempts+1, updated_at=?3
                 WHERE id = (
                    SELECT t.id FROM tasks t
                    WHERE t.status IN ('queued','waiting_model') AND t.run_after <= ?3
                      AND (
                        (COALESCE(json_extract(t.payload_json, '$.source'), '') = 'handoff'
                         AND (SELECT COUNT(*) FROM tasks r
                              WHERE r.user_id = t.user_id AND r.status = 'running'
                                AND COALESCE(json_extract(r.payload_json, '$.source'), '') = 'handoff') < ?5)
                        OR
                        (COALESCE(json_extract(t.payload_json, '$.source'), '') <> 'handoff'
                         AND (SELECT COUNT(*) FROM tasks r
                              WHERE r.user_id = t.user_id AND r.status = 'running'
                                AND COALESCE(json_extract(r.payload_json, '$.source'), '') <> 'handoff') < ?4)
                      )
                    ORDER BY t.priority DESC,
                             COALESCE(json_extract(t.payload_json, '$.source'), '') = 'handoff' ASC,
                             (SELECT COUNT(*) FROM tasks r
                              WHERE r.user_id = t.user_id AND r.status = 'running') ASC,
                             t.created_at ASC
                    LIMIT 1
                 )
                 RETURNING id, kind, bot, payload_json, status, priority, attempts, max_attempts,
                    run_after, lease_until, worker_id, fencing_token, uncertain, last_error,
                    created_at, updated_at, user_id",
                params![
                    worker_id,
                    to_string(lease_until),
                    to_string(now),
                    cap(limits.max_turns_per_user),
                    cap(limits.max_active_children)
                ],
                map_task,
            )
            .optional()?;
        transaction.commit()?;
        Ok(task)
    }

    /// Complete the acting user's task. The worker passes the task's owning
    /// user, resolved from [`Store::claim_task`].
    pub fn complete_task(&self, user_id: &str, id: &str, fencing_token: i64) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET status='done', lease_until=NULL, worker_id=NULL, updated_at=?1
             WHERE id=?2 AND fencing_token=?3 AND status='running' AND user_id=?4",
            params![now_string(), id, fencing_token, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Extend a running task's lease to `until`. Only the holder of the current
    /// fencing token renews, so a task that was reclaimed after its lease
    /// expired cannot be kept alive by the worker that lost it.
    pub fn renew_task_lease(
        &self,
        user_id: &str,
        id: &str,
        fencing_token: i64,
        until: DateTime<Utc>,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET lease_until=?1, updated_at=?2
             WHERE id=?3 AND fencing_token=?4 AND status='running' AND user_id=?5",
            params![to_string(until), now_string(), id, fencing_token, user_id],
        )?;
        Ok(changed == 1)
    }

    pub fn fail_task(
        &self,
        user_id: &str,
        id: &str,
        fencing_token: i64,
        error: &str,
        retry_backoff_secs: u64,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let now = utc_now();
        let task = connection
            .query_row(
                "SELECT attempts, max_attempts, uncertain FROM tasks
                 WHERE id=?1 AND fencing_token=?2 AND user_id=?3",
                params![id, fencing_token, user_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)? != 0,
                    ))
                },
            )
            .optional()?;
        let Some((attempts, max_attempts, uncertain)) = task else {
            return Ok(false);
        };
        let (status, run_after) = if uncertain {
            // An outbound effect may have happened: never replay, hand it to
            // the owner.
            (TASK_NEEDS_REVIEW, now)
        } else if attempts >= max_attempts {
            ("failed", now)
        } else {
            let delay = retry_backoff_secs.saturating_mul(attempts.max(1) as u64);
            (
                "queued",
                now + chrono::Duration::seconds(delay.min(3600) as i64),
            )
        };
        let changed = connection.execute(
            "UPDATE tasks SET status=?1, last_error=?2, run_after=?3, lease_until=NULL, worker_id=NULL, updated_at=?4
             WHERE id=?5 AND fencing_token=?6 AND status='running' AND user_id=?7",
            params![
                status,
                truncate(error, 2000),
                to_string(run_after),
                to_string(now),
                id,
                fencing_token,
                user_id
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn fail_task_final(
        &self,
        user_id: &str,
        id: &str,
        fencing_token: i64,
        error: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET status=CASE WHEN uncertain=1 THEN 'needs_review' ELSE 'failed' END,
                last_error=?1, lease_until=NULL, worker_id=NULL, updated_at=?2
             WHERE id=?3 AND fencing_token=?4 AND status='running' AND user_id=?5",
            params![
                truncate(error, 2000),
                now_string(),
                id,
                fencing_token,
                user_id
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn await_approval_task(&self, user_id: &str, id: &str, fencing_token: i64) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET status='awaiting_approval', lease_until=NULL, worker_id=NULL, updated_at=?1
             WHERE id=?2 AND fencing_token=?3 AND status='running' AND user_id=?4",
            params![now_string(), id, fencing_token, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Flag the acting user's running task: an outbound effect is being
    /// dispatched and its outcome is not yet known. A flagged task is never
    /// replayed; if its worker dies or fails it goes to `needs_review`.
    pub fn mark_task_uncertain(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET uncertain=1, updated_at=?1
             WHERE id=?2 AND user_id=?3 AND status='running'",
            params![now_string(), id, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Clear the flag once the dispatched effect has a known outcome
    /// (executed, or failed without having been sent).
    pub fn clear_task_uncertain(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET uncertain=0, updated_at=?1
             WHERE id=?2 AND user_id=?3 AND status='running'",
            params![now_string(), id, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Park a running task until a model route is ready. Releases the lease
    /// and does not count the pause as an attempt. The worker claims it again
    /// at `run_after`, and the turn resumes from its stored state.
    pub fn park_task_waiting_model(
        &self,
        user_id: &str,
        id: &str,
        fencing_token: i64,
        run_after: DateTime<Utc>,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET status='waiting_model', run_after=?1, attempts=MAX(attempts-1, 0),
                lease_until=NULL, worker_id=NULL, updated_at=?2
             WHERE id=?3 AND fencing_token=?4 AND status='running' AND user_id=?5",
            params![
                to_string(run_after),
                now_string(),
                id,
                fencing_token,
                user_id
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn requeue_task(&self, user_id: &str, id: &str, run_after: DateTime<Utc>) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET status='queued', run_after=?1, lease_until=NULL, worker_id=NULL, updated_at=?2
             WHERE id=?3 AND user_id=?4 AND status IN ('awaiting_approval','running','waiting_model')",
            params![to_string(run_after), now_string(), id, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Recover tasks whose worker lease expired. Cross-user by design: a
    /// crashed worker strand tasks of every user; lease recovery must return
    /// them to the shared queue regardless of owner.
    pub fn recover_expired_tasks(&self) -> Result<usize> {
        let connection = self.connection()?;
        Ok(connection.execute(
            "UPDATE tasks SET
                status=CASE WHEN uncertain=1 THEN 'needs_review' ELSE 'queued' END,
                last_error=CASE WHEN uncertain=1 THEN 'outcome unknown after worker lease expiry' ELSE last_error END,
                lease_until=NULL, worker_id=NULL, updated_at=?1
             WHERE status='running' AND lease_until IS NOT NULL AND lease_until < ?1",
            params![now_string()],
        )?)
    }

    /// The acting user's task by id; another user's task is
    /// indistinguishable from a missing one.
    pub fn get_task(&self, user_id: &str, id: &str) -> Result<Task> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, kind, bot, payload_json, status, priority, attempts, max_attempts,
                        run_after, lease_until, worker_id, fencing_token, uncertain, last_error,
                        created_at, updated_at, user_id
                 FROM tasks WHERE id=?1 AND user_id=?2",
                params![id, user_id],
                map_task,
            )
            .optional()?
            .ok_or_else(|| SeraError::NotFound(format!("task {id}")))
    }

    /// Queue one task for the acting user without a quota check. Every task
    /// carries its owner; the worker later executes it under this id.
    ///
    /// This is the low-level insert for work that continues an already
    /// counted request (approval resumes, handoffs, team fan-out) and for
    /// admin-configured scheduled routines. User-initiated enqueues go
    /// through [`Store::enqueue_task_with_quota`].
    pub fn enqueue_task(
        &self,
        user_id: &str,
        kind: &str,
        bot: &str,
        payload: &Value,
        priority: i64,
        run_after: DateTime<Utc>,
    ) -> Result<Task> {
        self.enqueue_task_inner(user_id, kind, bot, payload, priority, run_after, None)
    }

    /// Queue one task for the acting user, enforcing the user's daily task
    /// quota inside the same immediate transaction as the insert.
    ///
    /// The quota window is the **UTC calendar day** (`created_at >= today
    /// 00:00:00Z`), the same bucketing `usage_rollup` uses for its `per_day`
    /// rows. A user at the limit gets an explicit `Validation` error naming
    /// the limit and no row is written. `BEGIN IMMEDIATE` takes the write lock
    /// before the count, so two concurrent enqueues for the same user cannot
    /// both claim the last slot.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_task_with_quota(
        &self,
        user_id: &str,
        kind: &str,
        bot: &str,
        payload: &Value,
        priority: i64,
        run_after: DateTime<Utc>,
        daily_limit: u64,
    ) -> Result<Task> {
        self.enqueue_task_inner(
            user_id,
            kind,
            bot,
            payload,
            priority,
            run_after,
            Some(daily_limit),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_task_inner(
        &self,
        user_id: &str,
        kind: &str,
        bot: &str,
        payload: &Value,
        priority: i64,
        run_after: DateTime<Utc>,
        daily_limit: Option<u64>,
    ) -> Result<Task> {
        let now = utc_now();
        let id = new_id();
        let connection = self.connection()?;
        match daily_limit {
            Some(daily_limit) => {
                let limit = i64::try_from(daily_limit).unwrap_or(i64::MAX);
                let day_start = start_of_utc_day(now.date_naive())?;
                let transaction =
                    Transaction::new_unchecked(&connection, TransactionBehavior::Immediate)?;
                let used: i64 = transaction.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE user_id = ?1 AND created_at >= ?2",
                    params![user_id, to_string(day_start)],
                    |row| row.get(0),
                )?;
                if used >= limit {
                    return Err(SeraError::Validation(format!(
                        "daily task quota exceeded: {daily_limit} tasks per user per UTC day"
                    )));
                }
                insert_task_row(
                    &transaction,
                    &id,
                    user_id,
                    kind,
                    bot,
                    payload,
                    priority,
                    run_after,
                    now,
                )?;
                transaction.commit()?;
            }
            None => {
                insert_task_row(
                    &connection,
                    &id,
                    user_id,
                    kind,
                    bot,
                    payload,
                    priority,
                    run_after,
                    now,
                )?;
            }
        }
        drop(connection);
        self.get_task(user_id, &id)
    }

    /// Tasks the acting user enqueued since UTC midnight today. Matches the
    /// window enforced by [`Store::enqueue_task_with_quota`].
    pub fn daily_task_count(&self, user_id: &str) -> Result<i64> {
        let now = utc_now();
        let day_start = start_of_utc_day(now.date_naive())?;
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM tasks WHERE user_id = ?1 AND created_at >= ?2",
            params![user_id, to_string(day_start)],
            |row| row.get(0),
        )?)
    }

    /// Tasks of the acting user still in flight.
    pub fn pending_task_count(&self, user_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM tasks
             WHERE user_id = ?1 AND status IN ('queued','running','awaiting_approval','waiting_model')",
            params![user_id],
            |row| row.get(0),
        )?)
    }

    /// Tasks of every user still in flight. Cross-user by design: the
    /// restart gate must know about the whole queue — a restart strands any
    /// user's running task, not just the requesting admin's.
    pub fn pending_task_count_all(&self) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status IN ('queued','running','awaiting_approval','waiting_model')",
            [],
            |row| row.get(0),
        )?)
    }

    /// Cancel the acting user's task.
    pub fn cancel_task(&self, user_id: &str, id: &str, reason: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE tasks SET status='cancelled', last_error=?1, lease_until=NULL, worker_id=NULL, updated_at=?2
             WHERE id=?3 AND user_id=?4 AND status IN ('queued','running','awaiting_approval','waiting_model')",
            params![truncate(reason, 2000), now_string(), id, user_id],
        )?;
        Ok(changed == 1)
    }

    /// Reconcile actions left in `dispatching` by a crash. Cross-user by
    /// design: crash recovery must mark every interrupted dispatch
    /// regardless of which user's task was running when the process died.
    pub fn reconcile_dispatching_actions(&self) -> Result<usize> {
        let connection = self.connection()?;
        Ok(connection.execute(
            "UPDATE actions SET status='outcome_unknown', outcome_json=?1, updated_at=?2
             WHERE status='dispatching'",
            params![
                serde_json::to_string(&serde_json::json!({
                    "error": "process stopped after dispatch; external outcome must be reconciled by the owner"
                }))?,
                now_string()
            ],
        )?)
    }

    /// Active account ids (for cross-user maintenance such as reliability enqueue).
    pub fn list_active_user_ids(&self) -> Result<Vec<String>> {
        let connection = self.connection()?;
        let mut statement =
            connection.prepare("SELECT id FROM users WHERE status = 'active' ORDER BY id ASC")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Per-user watcher overlay rows (B3).
    pub fn list_user_sources(&self, user_id: &str) -> Result<Vec<UserSourceRow>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT name, origin, url, kind, enabled
             FROM user_sources WHERE user_id = ?1 ORDER BY name ASC",
        )?;
        let rows = statement.query_map(params![user_id], |row| {
            Ok(UserSourceRow {
                name: row.get(0)?,
                origin: row.get(1)?,
                url: row.get(2)?,
                kind: row.get(3)?,
                enabled: row.get::<_, i64>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn upsert_user_source_overlay(
        &self,
        user_id: &str,
        name: &str,
        enabled: bool,
        kind: &str,
    ) -> Result<()> {
        if name.trim().is_empty() || name.chars().count() > 128 {
            return Err(SeraError::Validation("invalid source name".into()));
        }
        let now = now_string();
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE user_sources
             SET enabled = ?1, updated_at = ?2
             WHERE user_id = ?3 AND name = ?4 AND origin = 'overlay'",
            params![enabled as i64, now, user_id, name],
        )?;
        if changed == 0 {
            connection.execute(
                "INSERT INTO user_sources(
                    id, user_id, name, origin, url, kind, enabled, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, 'overlay', NULL, ?4, ?5, ?6, ?6)",
                params![new_id(), user_id, name, kind, enabled as i64, now],
            )?;
        }
        Ok(())
    }

    /// The caller's install of one plugin: `(enabled, installed_version)`.
    pub fn marketplace_install(&self, user_id: &str, slug: &str) -> Result<Option<(bool, String)>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT enabled, installed_version FROM marketplace_installs
                 WHERE user_id = ?1 AND slug = ?2",
                params![user_id, slug],
                |row| Ok((row.get::<_, i64>(0)? != 0, row.get::<_, String>(1)?)),
            )
            .optional()?)
    }

    /// Every plugin the caller has installed, as `(slug, enabled, version)`.
    pub fn marketplace_installs(&self, user_id: &str) -> Result<Vec<(String, bool, String)>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT slug, enabled, installed_version FROM marketplace_installs
             WHERE user_id = ?1 ORDER BY slug ASC",
        )?;
        let rows = statement.query_map(params![user_id], |row| {
            Ok((row.get(0)?, row.get::<_, i64>(1)? != 0, row.get(2)?))
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Record an install, or keep an existing one unchanged (idempotent).
    /// Returns `true` when a new row was written.
    pub fn marketplace_install_insert(
        &self,
        user_id: &str,
        slug: &str,
        version: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let now = now_string();
        let changed = connection.execute(
            "INSERT INTO marketplace_installs(user_id, slug, enabled, installed_version, installed_at, updated_at)
             VALUES (?1, ?2, 0, ?3, ?4, ?4)
             ON CONFLICT(user_id, slug) DO NOTHING",
            params![user_id, slug, version, now],
        )?;
        Ok(changed == 1)
    }

    /// Turn an install on or off. `false` when the caller has no such install.
    pub fn marketplace_install_set_enabled(
        &self,
        user_id: &str,
        slug: &str,
        enabled: bool,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE marketplace_installs SET enabled = ?1, updated_at = ?2
             WHERE user_id = ?3 AND slug = ?4",
            params![enabled as i64, now_string(), user_id, slug],
        )?;
        Ok(changed == 1)
    }

    /// Add or relabel one marketplace account for the caller. A new account
    /// starts as `needs_sign_in`; an existing one keeps its state.
    pub fn marketplace_account_upsert(
        &self,
        user_id: &str,
        slug: &str,
        account_id: &str,
        label: &str,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO marketplace_accounts(user_id, slug, account_id, label, state, created_at)
             VALUES (?1, ?2, ?3, ?4, 'needs_sign_in', ?5)
             ON CONFLICT(user_id, slug, account_id) DO UPDATE SET label = excluded.label",
            params![user_id, slug, account_id, label, now_string()],
        )?;
        Ok(())
    }

    /// The caller's accounts for one plugin, oldest first.
    pub fn marketplace_accounts(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Vec<MarketplaceAccount>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT slug, account_id, label, state, last_error, last_ok_at, created_at
             FROM marketplace_accounts WHERE user_id = ?1 AND slug = ?2
             ORDER BY created_at ASC, account_id ASC",
        )?;
        let rows = statement.query_map(params![user_id, slug], |row| {
            Ok(MarketplaceAccount {
                slug: row.get(0)?,
                account_id: row.get(1)?,
                label: row.get(2)?,
                state: row.get(3)?,
                last_error: row.get(4)?,
                last_ok_at: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Record an account's state. `error` is kept for the owner to read, and
    /// `ready` stamps `last_ok_at` and clears it. `false` when the caller has
    /// no such account.
    pub fn marketplace_account_set_state(
        &self,
        user_id: &str,
        slug: &str,
        account_id: &str,
        state: &str,
        error: Option<&str>,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let now = now_string();
        let changed = connection.execute(
            "UPDATE marketplace_accounts
             SET state = ?1,
                 last_error = ?2,
                 last_ok_at = CASE WHEN ?1 = 'ready' THEN ?3 ELSE last_ok_at END
             WHERE user_id = ?4 AND slug = ?5 AND account_id = ?6",
            params![state, error, now, user_id, slug, account_id],
        )?;
        Ok(changed == 1)
    }

    /// Remove one of the caller's marketplace accounts. `false` when absent.
    pub fn marketplace_account_delete(
        &self,
        user_id: &str,
        slug: &str,
        account_id: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM marketplace_accounts
             WHERE user_id = ?1 AND slug = ?2 AND account_id = ?3",
            params![user_id, slug, account_id],
        )?;
        Ok(changed == 1)
    }

    /// The caller's override for one plugin tool: `"ask"`, `"allow"` or none.
    pub fn marketplace_tool_mode(
        &self,
        user_id: &str,
        slug: &str,
        tool: &str,
    ) -> Result<Option<String>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT mode FROM marketplace_tool_policy
                 WHERE user_id = ?1 AND slug = ?2 AND tool = ?3",
                params![user_id, slug, tool],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Set (`Some("ask" | "allow")`) or clear (`None`) the caller's override.
    pub fn marketplace_tool_mode_set(
        &self,
        user_id: &str,
        slug: &str,
        tool: &str,
        mode: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        match mode {
            Some(mode) => connection.execute(
                "INSERT INTO marketplace_tool_policy(user_id, slug, tool, mode, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(user_id, slug, tool)
                 DO UPDATE SET mode = excluded.mode, updated_at = excluded.updated_at",
                params![user_id, slug, tool, mode, now_string()],
            )?,
            None => connection.execute(
                "DELETE FROM marketplace_tool_policy
                 WHERE user_id = ?1 AND slug = ?2 AND tool = ?3",
                params![user_id, slug, tool],
            )?,
        };
        Ok(())
    }

    /// Remove the caller's install. `false` when there was none.
    pub fn marketplace_install_delete(&self, user_id: &str, slug: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM marketplace_installs WHERE user_id = ?1 AND slug = ?2",
            params![user_id, slug],
        )?;
        Ok(changed == 1)
    }

    /// The caller's native GitHub connection (no token), if any.
    pub fn github_connector(&self, user_id: &str) -> Result<Option<GithubConnection>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT login, gh_user_id, state, access_expires_at, refresh_expires_at, updated_at
                 FROM github_connector WHERE user_id = ?1",
                params![user_id],
                |row| {
                    Ok(GithubConnection {
                        login: row.get(0)?,
                        gh_user_id: row.get(1)?,
                        state: row.get(2)?,
                        access_expires_at: row.get(3)?,
                        refresh_expires_at: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// Record a finished GitHub sign-in for the caller, replacing any earlier one.
    pub fn github_connector_put(
        &self,
        user_id: &str,
        login: &str,
        gh_user_id: i64,
        access_expires_at: Option<&str>,
        refresh_expires_at: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO github_connector(user_id, login, gh_user_id, state,
                 access_expires_at, refresh_expires_at, updated_at)
             VALUES (?1, ?2, ?3, 'connected', ?4, ?5, ?6)
             ON CONFLICT(user_id) DO UPDATE SET
                 login = excluded.login, gh_user_id = excluded.gh_user_id,
                 state = 'connected', access_expires_at = excluded.access_expires_at,
                 refresh_expires_at = excluded.refresh_expires_at,
                 updated_at = excluded.updated_at",
            params![
                user_id,
                login,
                gh_user_id,
                access_expires_at,
                refresh_expires_at,
                now_string()
            ],
        )?;
        Ok(())
    }

    /// Record new token lifetimes after a refresh and mark the login connected.
    pub fn github_connector_refreshed(
        &self,
        user_id: &str,
        access_expires_at: Option<&str>,
        refresh_expires_at: Option<&str>,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE github_connector SET state = 'connected', access_expires_at = ?1,
                 refresh_expires_at = ?2, updated_at = ?3 WHERE user_id = ?4",
            params![access_expires_at, refresh_expires_at, now_string(), user_id],
        )?;
        Ok(changed == 1)
    }

    /// Set the caller's GitHub state (`connected`, `expired`, `needs_sign_in`).
    /// The login stays, so the member sees who they were signed in as.
    pub fn github_connector_set_state(&self, user_id: &str, state: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE github_connector SET state = ?1, updated_at = ?2 WHERE user_id = ?3",
            params![state, now_string(), user_id],
        )?;
        Ok(changed == 1)
    }

    /// Remove the caller's GitHub connection row. `false` when there was none.
    pub fn github_connector_delete(&self, user_id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM github_connector WHERE user_id = ?1",
            params![user_id],
        )?;
        Ok(changed == 1)
    }

    /// Bind an extra chat to the bot it talks to. `carried_from` names the
    /// chat whose summary the new chat starts with, if any.
    pub fn bind_bot_chat(
        &self,
        user_id: &str,
        conversation_id: &str,
        bot_id: &str,
        carried_from: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO bot_chats(conversation_id, user_id, bot_id, carried_from, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![conversation_id, user_id, bot_id, carried_from, now_string()],
        )?;
        Ok(())
    }

    /// The bot an extra chat talks to, or `None` for any other conversation.
    pub fn bot_for_chat(&self, user_id: &str, conversation_id: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT bot_id FROM bot_chats WHERE conversation_id = ?1 AND user_id = ?2",
                params![conversation_id, user_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The extra chats of one bot, oldest first.
    pub fn bot_chat_rows(&self, user_id: &str, bot_id: &str) -> Result<Vec<BotChatRow>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT conversation_id, carried_from, created_at FROM bot_chats
             WHERE user_id = ?1 AND bot_id = ?2
             ORDER BY created_at ASC, conversation_id ASC",
        )?;
        let rows = statement.query_map(params![user_id, bot_id], |row| {
            Ok(BotChatRow {
                conversation_id: row.get(0)?,
                carried_from: row.get(1)?,
                created_at: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// User turns between memory refreshes for one bot (the default if unset).
    pub fn bot_refresh_every(&self, user_id: &str, bot_id: &str) -> Result<u32> {
        let connection = self.connection()?;
        let every: Option<i64> = connection
            .query_row(
                "SELECT refresh_every_turns FROM bot_chat_settings
                 WHERE user_id = ?1 AND bot_id = ?2",
                params![user_id, bot_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(every
            .map(|value| value as u32)
            .unwrap_or(DEFAULT_REFRESH_EVERY_TURNS))
    }

    /// Set the memory refresh interval for one bot, within 5 to 500 user turns.
    pub fn set_bot_refresh_every(&self, user_id: &str, bot_id: &str, every: u32) -> Result<()> {
        if !(MIN_REFRESH_EVERY_TURNS..=MAX_REFRESH_EVERY_TURNS).contains(&every) {
            return Err(SeraError::Validation(
                "refresh_every_turns must be 5 to 500".into(),
            ));
        }
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO bot_chat_settings(user_id, bot_id, refresh_every_turns, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id, bot_id) DO UPDATE SET
                refresh_every_turns = excluded.refresh_every_turns,
                updated_at = excluded.updated_at",
            params![user_id, bot_id, every as i64, now_string()],
        )?;
        Ok(())
    }

    /// The owner's user messages in one conversation.
    pub fn count_user_turns(&self, user_id: &str, conversation_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM messages
             WHERE user_id = ?1 AND conversation_id = ?2 AND role = 'user'",
            params![user_id, conversation_id],
            |row| row.get(0),
        )?)
    }

    pub fn add_member_rss_source(&self, user_id: &str, name: &str, url: &str) -> Result<()> {
        if name.trim().is_empty() || name.chars().count() > 128 {
            return Err(SeraError::Validation("invalid source name".into()));
        }
        let now = now_string();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO user_sources(
                id, user_id, name, origin, url, kind, enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, 'member', ?4, 'rss', 1, ?5, ?5)",
            params![new_id(), user_id, name, url, now],
        )?;
        Ok(())
    }

    pub fn delete_member_rss_source(&self, user_id: &str, name: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM user_sources WHERE user_id = ?1 AND name = ?2 AND origin = 'member'",
            params![user_id, name],
        )?;
        Ok(changed == 1)
    }

    /// Change a member's own RSS feed. `None` leaves a field as it is. Returns
    /// `false` when the caller has no member feed by that name.
    pub fn update_member_rss_source(
        &self,
        user_id: &str,
        name: &str,
        enabled: Option<bool>,
        url: Option<&str>,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE user_sources
             SET enabled = COALESCE(?1, enabled), url = COALESCE(?2, url), updated_at = ?3
             WHERE user_id = ?4 AND name = ?5 AND origin = 'member'",
            params![
                enabled.map(|value| value as i64),
                url,
                now_string(),
                user_id,
                name
            ],
        )?;
        Ok(changed == 1)
    }

    /// Remove the caller's schedule for one routine. Returns `false` if there
    /// was none. A removed routine can be scheduled again with a PUT.
    pub fn delete_routine(&self, user_id: &str, name: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM routines WHERE user_id = ?1 AND name = ?2",
            params![user_id, name],
        )?;
        Ok(changed == 1)
    }

    /// Latest run still failing before `cutoff` for one of the configured source names.
    pub fn user_has_stale_failed_sources(
        &self,
        user_id: &str,
        source_names: &[String],
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool> {
        if source_names.is_empty() {
            return Ok(false);
        }
        let connection = self.connection()?;
        let cutoff = cutoff.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        for name in source_names {
            let failed: Option<i64> = connection
                .query_row(
                    "SELECT ok FROM source_runs
                     WHERE user_id = ?1 AND source = ?2
                     ORDER BY started_at DESC LIMIT 1",
                    params![user_id, name],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(ok) = failed else {
                continue;
            };
            if ok != 0 {
                continue;
            }
            let started: String = connection.query_row(
                "SELECT started_at FROM source_runs
                 WHERE user_id = ?1 AND source = ?2
                 ORDER BY started_at DESC LIMIT 1",
                params![user_id, name],
                |row| row.get(0),
            )?;
            if started <= cutoff {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn reliability_enqueue_count_today(
        &self,
        user_id: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<u32> {
        let day_start = start_of_utc_day(now.date_naive())?;
        let start = day_start.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM reliability_enqueues
             WHERE user_id = ?1 AND enqueued_at >= ?2",
            params![user_id, start],
            |row| row.get(0),
        )?;
        Ok(count as u32)
    }

    pub fn record_reliability_enqueue(
        &self,
        user_id: &str,
        now: chrono::DateTime<chrono::Utc>,
        trigger_source: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO reliability_enqueues(id, user_id, enqueued_at, trigger_source)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                new_id(),
                user_id,
                now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                trigger_source,
            ],
        )?;
        Ok(())
    }

    /// Enabled routines whose `next_run_at` is still in the past (Wave C4 scheduler lag).
    pub fn count_scheduler_lag(&self, now: chrono::DateTime<chrono::Utc>) -> Result<(u64, u64)> {
        let connection = self.connection()?;
        let now_string = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut statement = connection
            .prepare("SELECT next_run_at FROM routines WHERE enabled = 1 AND next_run_at <= ?1")?;
        let rows = statement.query_map(params![now_string], |row| row.get::<_, String>(0))?;
        let mut count = 0u64;
        let mut max_lag = 0u64;
        for next in rows {
            let next = next?;
            if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&next) {
                let lag = now
                    .signed_duration_since(parsed.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0) as u64;
                count += 1;
                max_lag = max_lag.max(lag);
            }
        }
        Ok((count, max_lag))
    }

    /// Uncertain watcher tasks (scheduled work that ended without a known outcome).
    pub fn count_uncertain_watcher_tasks(&self) -> Result<u64> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM tasks WHERE uncertain = 1 AND bot = 'watcher'",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// Create a consistent SQLite backup without overwriting an existing file.
    pub fn backup_to(&self, destination: &Path) -> Result<()> {
        if destination.exists() {
            return Err(SeraError::Validation(
                "backup destination already exists".into(),
            ));
        }
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let connection = self.connection()?;
        connection.execute("VACUUM INTO ?1", params![destination.to_string_lossy()])?;
        Ok(())
    }

    // ── Prompt templates (0.75) ───────────────────────────────────────────────

    pub fn list_prompt_templates(&self, user_id: &str) -> Result<Vec<PromptTemplateRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT id, user_id, slash, title, body, bot_name, created_at, updated_at
             FROM prompt_templates
             WHERE user_id = ?1
             ORDER BY slash ASC",
        )?;
        let rows = stmt.query_map(params![user_id], prompt_template_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_prompt_template(
        &self,
        user_id: &str,
        slash: &str,
    ) -> Result<Option<PromptTemplateRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, user_id, slash, title, body, bot_name, created_at, updated_at
                 FROM prompt_templates
                 WHERE user_id = ?1 AND slash = ?2",
                params![user_id, slash],
                prompt_template_from_row,
            )
            .optional()
            .map_err(SeraError::from)
    }

    pub fn upsert_prompt_template(
        &self,
        user_id: &str,
        slash: &str,
        title: &str,
        body: &str,
        bot_name: Option<&str>,
    ) -> Result<PromptTemplateRow> {
        let slash = slash.trim().trim_start_matches('/').to_lowercase();
        if slash.is_empty()
            || slash.len() > 64
            || !slash
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(SeraError::Validation(
                "slash command must be 1-64 alphanumeric, '-' or '_' characters".into(),
            ));
        }
        if title.trim().is_empty() || title.chars().count() > 128 {
            return Err(SeraError::Validation("invalid template title".into()));
        }
        if body.trim().is_empty() || body.chars().count() > 8_000 {
            return Err(SeraError::Validation("invalid template body".into()));
        }
        let now = now_string();
        let id = new_id();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO prompt_templates(id, user_id, slash, title, body, bot_name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(user_id, slash) DO UPDATE SET
                 title = excluded.title,
                 body = excluded.body,
                 bot_name = excluded.bot_name,
                 updated_at = excluded.updated_at",
            params![id, user_id, slash, title.trim(), body, bot_name, now],
        )?;
        drop(connection);
        self.get_prompt_template(user_id, &slash)?
            .ok_or_else(|| SeraError::Internal("upserted prompt template missing".into()))
    }

    pub fn delete_prompt_template(&self, user_id: &str, slash: &str) -> Result<bool> {
        let slash = slash.trim().trim_start_matches('/').to_lowercase();
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM prompt_templates WHERE user_id = ?1 AND slash = ?2",
            params![user_id, slash],
        )?;
        Ok(changed > 0)
    }

    // ── Routine runs (0.75) ───────────────────────────────────────────────────

    pub fn record_routine_run_start(&self, user_id: &str, routine_name: &str) -> Result<String> {
        let id = new_id();
        let now = now_string();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO routine_runs(id, user_id, routine_name, status, started_at)
             VALUES (?1, ?2, ?3, 'running', ?4)",
            params![id, user_id, routine_name, now],
        )?;
        Ok(id)
    }

    pub fn record_routine_run_finish(
        &self,
        user_id: &str,
        run_id: &str,
        status: &str,
        summary: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let now = now_string();
        let mut auto_paused: Option<(String, i64, String)> = None;
        {
            let connection = self.connection()?;
            let routine_name: Option<String> = connection
                .query_row(
                    "SELECT routine_name FROM routine_runs WHERE id = ?1 AND user_id = ?2",
                    params![run_id, user_id],
                    |row| row.get(0),
                )
                .optional()?;
            connection.execute(
                "UPDATE routine_runs
                 SET status = ?1, summary = ?2, error = ?3, finished_at = ?4
                 WHERE id = ?5 AND user_id = ?6",
                params![status, summary, error, now, run_id, user_id],
            )?;

            if let Some(routine_name) = routine_name {
                if status == "completed" {
                    connection.execute(
                        "UPDATE routines
                         SET consecutive_failures = 0, paused_reason = NULL, updated_at = ?1
                         WHERE user_id = ?2 AND name = ?3",
                        params![now, user_id, routine_name],
                    )?;
                } else if status == "failed" {
                    let row: Option<(i64, i64)> = connection
                        .query_row(
                            "SELECT consecutive_failures, enabled FROM routines WHERE user_id = ?1 AND name = ?2",
                            params![user_id, routine_name],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .optional()?;
                    if let Some((prev_failures, enabled)) = row {
                        let next_failures = prev_failures.saturating_add(1);
                        let threshold = crate::scheduler::ROUTINE_MAX_CONSECUTIVE_FAILURES;
                        if next_failures >= threshold && enabled != 0 {
                            let err_preview =
                                crate::util::truncate_chars(error.unwrap_or("unknown error"), 200);
                            let reason = format!(
                                "Auto-paused after {next_failures} consecutive failures: {err_preview}"
                            );
                            connection.execute(
                                "UPDATE routines
                                 SET consecutive_failures = ?1, enabled = 0, paused_reason = ?2, updated_at = ?3
                                 WHERE user_id = ?4 AND name = ?5",
                                params![next_failures, reason, now, user_id, routine_name],
                            )?;
                            auto_paused = Some((routine_name, next_failures, reason));
                        } else {
                            connection.execute(
                                "UPDATE routines
                                 SET consecutive_failures = ?1, updated_at = ?2
                                 WHERE user_id = ?3 AND name = ?4",
                                params![next_failures, now, user_id, routine_name],
                            )?;
                        }
                    }
                }
            }
        }
        if let Some((routine_name, failures, reason)) = auto_paused {
            let details = serde_json::json!({
                "routine": routine_name,
                "failures": failures,
                "reason": reason,
            });
            let _ = self.record_audit(
                user_id,
                "routine.auto_paused",
                None,
                None,
                None,
                None,
                None,
                Some(&details),
            );
            let _ = self.append_event(user_id, "routine.auto_paused", &details);
        }
        Ok(())
    }

    // ── Skill proposals (Teach-a-Task learning queue, v0.75.1) ──────────────

    pub const MAX_PENDING_SKILL_PROPOSALS: i64 = 50;

    #[allow(clippy::too_many_arguments)]
    pub fn create_skill_proposal(
        &self,
        user_id: &str,
        slug: &str,
        name: &str,
        description: &str,
        body: &str,
        rationale: &str,
        source_conversation_id: Option<&str>,
        source_bot: Option<&str>,
    ) -> Result<SkillProposalRow> {
        let now = now_string();
        let id = new_id();
        {
            let connection = self.connection()?;
            let pending_count: i64 = connection.query_row(
                "SELECT COUNT(*) FROM skill_proposals WHERE user_id = ?1 AND status = 'pending'",
                params![user_id],
                |row| row.get(0),
            )?;
            if pending_count >= Self::MAX_PENDING_SKILL_PROPOSALS {
                return Err(SeraError::Validation(format!(
                    "at most {} pending skill proposals allowed; approve or dismiss older ones first",
                    Self::MAX_PENDING_SKILL_PROPOSALS
                )));
            }
            connection.execute(
                "INSERT INTO skill_proposals(
                    id, user_id, slug, name, description, body, rationale,
                    source_conversation_id, source_bot, status, created_at, decided_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10, NULL)",
                params![
                    id,
                    user_id,
                    slug,
                    name,
                    description,
                    body,
                    rationale,
                    source_conversation_id,
                    source_bot,
                    now,
                ],
            )?;
        }
        self.get_skill_proposal(user_id, &id)?
            .ok_or_else(|| SeraError::Internal("inserted skill proposal missing".into()))
    }

    pub fn list_skill_proposals(
        &self,
        user_id: &str,
        status: Option<&str>,
    ) -> Result<Vec<SkillProposalRow>> {
        let connection = self.connection()?;
        let status_filter = status
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all");
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<SkillProposalRow> {
            Ok(SkillProposalRow {
                id: row.get(0)?,
                user_id: row.get(1)?,
                slug: row.get(2)?,
                name: row.get(3)?,
                description: row.get(4)?,
                body: row.get(5)?,
                rationale: row.get(6)?,
                source_conversation_id: row.get(7)?,
                source_bot: row.get(8)?,
                status: row.get(9)?,
                created_at: row.get(10)?,
                decided_at: row.get(11)?,
            })
        };
        if let Some(status) = status_filter {
            let mut stmt = connection.prepare(
                "SELECT id, user_id, slug, name, description, body, rationale,
                        source_conversation_id, source_bot, status, created_at, decided_at
                 FROM skill_proposals
                 WHERE user_id = ?1 AND status = ?2
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT 100",
            )?;
            let rows = stmt.query_map(params![user_id, status], map_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        } else {
            let mut stmt = connection.prepare(
                "SELECT id, user_id, slug, name, description, body, rationale,
                        source_conversation_id, source_bot, status, created_at, decided_at
                 FROM skill_proposals
                 WHERE user_id = ?1
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT 100",
            )?;
            let rows = stmt.query_map(params![user_id], map_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
    }

    pub fn get_skill_proposal(&self, user_id: &str, id: &str) -> Result<Option<SkillProposalRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, user_id, slug, name, description, body, rationale,
                        source_conversation_id, source_bot, status, created_at, decided_at
                 FROM skill_proposals
                 WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                |row| {
                    Ok(SkillProposalRow {
                        id: row.get(0)?,
                        user_id: row.get(1)?,
                        slug: row.get(2)?,
                        name: row.get(3)?,
                        description: row.get(4)?,
                        body: row.get(5)?,
                        rationale: row.get(6)?,
                        source_conversation_id: row.get(7)?,
                        source_bot: row.get(8)?,
                        status: row.get(9)?,
                        created_at: row.get(10)?,
                        decided_at: row.get(11)?,
                    })
                },
            )
            .optional()
            .map_err(SeraError::from)
    }

    pub fn decide_skill_proposal(
        &self,
        user_id: &str,
        id: &str,
        status: &str,
    ) -> Result<Option<SkillProposalRow>> {
        if status != "approved" && status != "rejected" {
            return Err(SeraError::Validation(
                "proposal decision must be approved or rejected".into(),
            ));
        }
        let now = now_string();
        let changed = {
            let connection = self.connection()?;
            connection.execute(
                "UPDATE skill_proposals
                 SET status = ?1, decided_at = ?2
                 WHERE id = ?3 AND user_id = ?4 AND status = 'pending'",
                params![status, now, id, user_id],
            )?
        };
        if changed == 0 {
            return Ok(None);
        }
        self.get_skill_proposal(user_id, id)
    }

    pub fn list_routine_runs(
        &self,
        user_id: &str,
        routine_name: &str,
        limit: usize,
    ) -> Result<Vec<RoutineRunRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT id, user_id, routine_name, status, summary, error, started_at, finished_at
             FROM routine_runs
             WHERE user_id = ?1 AND routine_name = ?2
             ORDER BY started_at DESC, rowid DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![user_id, routine_name, limit.clamp(1, 100) as i64],
            |row| {
                Ok(RoutineRunRow {
                    id: row.get(0)?,
                    user_id: row.get(1)?,
                    routine_name: row.get(2)?,
                    status: row.get(3)?,
                    summary: row.get(4)?,
                    error: row.get(5)?,
                    started_at: row.get(6)?,
                    finished_at: row.get(7)?,
                })
            },
        )?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // ── Library metadata (0.75) ───────────────────────────────────────────────

    pub fn upsert_library_meta(
        &self,
        user_id: &str,
        sha256: &str,
        display_name: Option<&str>,
        tags: Option<&[String]>,
    ) -> Result<LibraryMetaRow> {
        let now = now_string();
        let connection = self.connection()?;
        let existing: Option<(Option<String>, String, Option<String>)> = connection
            .query_row(
                "SELECT display_name, tags_json, deleted_at
                 FROM library_meta WHERE user_id = ?1 AND sha256 = ?2",
                params![user_id, sha256],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let new_name = match display_name {
            Some(name) => {
                let t = name.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_owned())
                }
            }
            None => existing.as_ref().and_then(|(n, _, _)| n.clone()),
        };
        let new_tags: Vec<String> = match tags {
            Some(list) => list
                .iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
            None => existing
                .as_ref()
                .and_then(|(_, j, _)| serde_json::from_str(j).ok())
                .unwrap_or_default(),
        };
        let tags_json = serde_json::to_string(&new_tags)?;
        let deleted_at = existing.and_then(|(_, _, d)| d);
        connection.execute(
            "INSERT INTO library_meta(user_id, sha256, display_name, tags_json, deleted_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id, sha256) DO UPDATE SET
                 display_name = excluded.display_name,
                 tags_json = excluded.tags_json,
                 updated_at = excluded.updated_at",
            params![user_id, sha256, new_name, tags_json, deleted_at, now],
        )?;
        Ok(LibraryMetaRow {
            sha256: sha256.to_owned(),
            display_name: new_name,
            tags: new_tags,
            deleted_at,
            updated_at: now,
        })
    }

    pub fn mark_library_deleted(&self, user_id: &str, sha256: &str, deleted: bool) -> Result<()> {
        let now = now_string();
        let deleted_at = deleted.then(|| now.clone());
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO library_meta(user_id, sha256, display_name, tags_json, deleted_at, updated_at)
             VALUES (?1, ?2, NULL, '[]', ?3, ?4)
             ON CONFLICT(user_id, sha256) DO UPDATE SET
                 deleted_at = excluded.deleted_at,
                 updated_at = excluded.updated_at",
            params![user_id, sha256, deleted_at, now],
        )?;
        Ok(())
    }

    pub fn get_library_meta_map(
        &self,
        user_id: &str,
    ) -> Result<std::collections::HashMap<String, LibraryMetaRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT sha256, display_name, tags_json, deleted_at, updated_at
             FROM library_meta WHERE user_id = ?1",
        )?;
        let rows = stmt.query_map(params![user_id], |row| {
            let tags_json: String = row.get(2)?;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            Ok(LibraryMetaRow {
                sha256: row.get(0)?,
                display_name: row.get(1)?,
                tags,
                deleted_at: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })?;
        let mut map = std::collections::HashMap::new();
        for row in rows {
            let row = row?;
            map.insert(row.sha256.clone(), row);
        }
        Ok(map)
    }

    // ── Indexed documents (0.75) ──────────────────────────────────────────────

    pub fn list_indexed_documents(&self, user_id: &str) -> Result<Vec<IndexedDocumentRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT d.id, d.source_path, d.sha256, d.title, d.mime, d.pages,
                    d.status, d.error,
                    (SELECT COUNT(*) FROM chunks c WHERE c.document_id = d.id),
                    d.created_at, d.updated_at
             FROM documents d
             WHERE d.user_id = ?1
             ORDER BY d.updated_at DESC, d.id ASC",
        )?;
        let rows = stmt.query_map(params![user_id], |row| {
            Ok(IndexedDocumentRow {
                id: row.get(0)?,
                source_path: row.get(1)?,
                sha256: row.get(2)?,
                title: row.get(3)?,
                mime: row.get(4)?,
                pages: row.get::<_, Option<i64>>(5)?.map(|p| p.max(0) as usize),
                status: row.get(6)?,
                error: row.get(7)?,
                chunk_count: row.get::<_, i64>(8)?.max(0) as usize,
                created_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn delete_indexed_document(&self, user_id: &str, document_id: &str) -> Result<bool> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owned: bool = tx
            .query_row(
                "SELECT 1 FROM documents WHERE id = ?1 AND user_id = ?2",
                params![document_id, user_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !owned {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM chunk_vectors
             WHERE chunk_id IN (SELECT id FROM chunks WHERE document_id = ?1)",
            params![document_id],
        )?;
        tx.execute(
            "DELETE FROM chunks WHERE document_id = ?1",
            params![document_id],
        )?;
        let changed = tx.execute(
            "DELETE FROM documents WHERE id = ?1 AND user_id = ?2",
            params![document_id, user_id],
        )?;
        tx.commit()?;
        Ok(changed > 0)
    }
}

/// One per-user watcher overlay row (B3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSourceRow {
    pub name: String,
    pub origin: String,
    pub url: Option<String>,
    pub kind: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredConversation {
    pub id: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
    pub last_message_at: Option<DateTime<Utc>>,
    pub unread_count: i64,
    pub branched_from: Option<String>,
    pub branch_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredConversationArtifact {
    pub action_id: String,
    pub tool: String,
    pub created_at: DateTime<Utc>,
    pub hash: String,
}

/// One artifact recorded in a conversation, with the filename and title
/// (0.27 conversation library tool).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConversationLibraryArtifact {
    pub hash: String,
    pub tool: String,
    pub filename: String,
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One row of the member's global Library (0.74.8): `kind` is `generated` (a
/// file a bot made in one of the member's conversations) or `uploaded` (the
/// member's own upload, recorded under `crate::library::LIBRARY_SCOPE`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryItemRow {
    pub kind: String,
    pub hash: String,
    pub tool: String,
    pub filename: String,
    pub title: Option<String>,
    pub conversation_id: String,
    pub conversation_title: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One `local:<root>/<path>` destination a tool wrote to on the owner's PC
/// (0.27 conversation library tool).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalFileDestination {
    pub tool: String,
    pub destination: String,
    pub created_at: DateTime<Utc>,
}

/// One matching conversation returned by [`Store::search_conversations`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConversationSearchHit {
    pub conversation_id: String,
    pub bot: String,
    pub title: String,
    pub message_id: String,
    pub role: String,
    pub snippet: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PromptTemplateRow {
    pub id: String,
    pub user_id: String,
    pub slash: String,
    pub title: String,
    pub body: String,
    pub bot_name: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutineRunRow {
    pub id: String,
    pub user_id: String,
    pub routine_name: String,
    pub status: String,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryMetaRow {
    pub sha256: String,
    pub display_name: Option<String>,
    pub tags: Vec<String>,
    pub deleted_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexedDocumentRow {
    pub id: String,
    pub source_path: String,
    pub sha256: String,
    pub title: String,
    pub mime: String,
    pub pages: Option<usize>,
    pub status: String,
    pub error: Option<String>,
    pub chunk_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

fn prompt_template_from_row(row: &Row<'_>) -> rusqlite::Result<PromptTemplateRow> {
    Ok(PromptTemplateRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        slash: row.get(2)?,
        title: row.get(3)?,
        body: row.get(4)?,
        bot_name: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn fts_query_tokens(query: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for token in query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() >= 2)
    {
        let owned = token.to_owned();
        if seen.insert(owned.clone()) {
            out.push(owned);
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

fn sanitize_llm_history(messages: Vec<LlmMessage>) -> Vec<LlmMessage> {
    let mut declared_tool_call_ids = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        match message.role {
            Role::System => continue,
            Role::Assistant => {
                for call in &message.tool_calls {
                    let id = call.id.trim();
                    if !id.is_empty() {
                        declared_tool_call_ids.insert(id.to_owned());
                    }
                }
                out.push(message);
            }
            Role::Tool => {
                let valid = message
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|id| !id.is_empty() && declared_tool_call_ids.contains(id));
                if valid {
                    out.push(message);
                }
            }
            Role::User => out.push(message),
        }
    }
    out
}

fn map_conversation_write(error: rusqlite::Error) -> SeraError {
    if let rusqlite::Error::SqliteFailure(err, _) = &error {
        if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
            || err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
        {
            return SeraError::InvalidState("conversation already exists".into());
        }
        if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY {
            return SeraError::Validation("invalid conversation parent".into());
        }
    }
    SeraError::Database(error)
}

fn conversation_kind_str(kind: crate::orchestration::ConversationKind) -> &'static str {
    use crate::orchestration::ConversationKind;
    match kind {
        ConversationKind::Section => "section",
        ConversationKind::Group => "group",
        ConversationKind::Direct => "direct",
        ConversationKind::Room => "room",
        ConversationKind::Legacy => "legacy",
    }
}

fn conversation_from_row(row: &Row<'_>) -> rusqlite::Result<StoredConversation> {
    Ok(StoredConversation {
        id: row.get(0)?,
        kind: row.get(1)?,
        parent_id: row.get(2)?,
        title: row.get(3)?,
        created_at: parse_datetime(&row.get::<_, String>(4)?),
        updated_at: parse_datetime(&row.get::<_, String>(5)?),
        archived_at: row
            .get::<_, Option<String>>(6)?
            .as_deref()
            .map(parse_datetime),
        last_message_at: row
            .get::<_, Option<String>>(7)?
            .as_deref()
            .map(parse_datetime),
        unread_count: row.get(8)?,
        branched_from: row.get(9)?,
        branch_count: row.get::<_, i64>(10)?.max(0) as usize,
    })
}

pub(crate) fn parse_stored_conversation_kind(
    kind: &str,
) -> Result<crate::orchestration::ConversationKind> {
    use crate::orchestration::ConversationKind;
    match kind {
        "section" => Ok(ConversationKind::Section),
        "group" => Ok(ConversationKind::Group),
        "direct" => Ok(ConversationKind::Direct),
        "room" => Ok(ConversationKind::Room),
        "legacy" => Ok(ConversationKind::Legacy),
        _ => Err(SeraError::Internal(
            "invalid stored conversation kind".into(),
        )),
    }
}

fn map_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        kind: row.get(1)?,
        bot: row.get(2)?,
        payload: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or(Value::Null),
        status: row.get(4)?,
        priority: row.get(5)?,
        attempts: row.get(6)?,
        max_attempts: row.get(7)?,
        run_after: parse_datetime(&row.get::<_, String>(8)?),
        lease_until: row
            .get::<_, Option<String>>(9)?
            .map(|value| parse_datetime(&value)),
        worker_id: row.get(10)?,
        fencing_token: row.get(11)?,
        uncertain: row.get::<_, i64>(12)? != 0,
        last_error: row.get(13)?,
        created_at: parse_datetime(&row.get::<_, String>(14)?),
        updated_at: parse_datetime(&row.get::<_, String>(15)?),
        user_id: row.get(16)?,
    })
}

fn map_approval(row: &Row<'_>) -> rusqlite::Result<Approval> {
    Ok(Approval {
        id: row.get(0)?,
        action_id: row.get(1)?,
        tool: row.get(2)?,
        summary: row.get(3)?,
        state: row.get(4)?,
        scope: row.get(5)?,
        expires_at: parse_datetime(&row.get::<_, String>(6)?),
        created_at: parse_datetime(&row.get::<_, String>(7)?),
        decided_at: row
            .get::<_, Option<String>>(8)?
            .map(|value| parse_datetime(&value)),
        note: row.get(9)?,
    })
}

fn parse_role(value: &str) -> Role {
    value.parse().unwrap_or(Role::User)
}

/// Insert one queued task row. Shared by the plain and quota-checked
/// enqueue paths so the row shape (and its owner) has one definition.
#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_task_row(
    connection: &rusqlite::Connection,
    id: &str,
    user_id: &str,
    kind: &str,
    bot: &str,
    payload: &Value,
    priority: i64,
    run_after: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<()> {
    connection.execute(
        "INSERT INTO tasks(id, kind, bot, payload_json, status, priority, attempts, max_attempts,
            run_after, lease_until, worker_id, fencing_token, uncertain, last_error, created_at, updated_at, user_id)
         VALUES (?1, ?2, ?3, ?4, 'queued', ?5, 0, 5, ?6, NULL, NULL, 0, 0, NULL, ?7, ?7, ?8)",
        params![
            id,
            kind,
            bot,
            serde_json::to_string(payload)?,
            priority,
            to_string(run_after),
            to_string(now),
            user_id
        ],
    )?;
    Ok(())
}

/// Midnight UTC on `day`. Naive midnight is always a valid time; the error
/// exists so a request path does not panic if that ever stops being true.
pub(crate) fn start_of_utc_day(day: chrono::NaiveDate) -> Result<DateTime<Utc>> {
    day.and_hms_opt(0, 0, 0)
        .map(|time| time.and_utc())
        .ok_or_else(|| SeraError::Internal("could not build the start of the UTC day".into()))
}

pub(crate) fn to_string(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn now_string() -> String {
    to_string(utc_now())
}

fn parse_datetime(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .unwrap_or_else(|_| utc_now())
}

fn device_token_from_row(row: &Row<'_>) -> rusqlite::Result<DeviceToken> {
    Ok(DeviceToken {
        id: row.get(0)?,
        label: row.get(1)?,
        user_id: row.get(2)?,
        created_at: parse_datetime(&row.get::<_, String>(3)?),
        last_used_at: row
            .get::<_, Option<String>>(4)?
            .as_deref()
            .map(parse_datetime),
        expires_at: row
            .get::<_, Option<String>>(5)?
            .as_deref()
            .map(parse_datetime),
        revoked_at: row
            .get::<_, Option<String>>(6)?
            .as_deref()
            .map(parse_datetime),
    })
}

fn user_from_row(row: &Row<'_>) -> rusqlite::Result<User> {
    let role: &str = &row.get::<_, String>(4)?;
    let status: &str = &row.get::<_, String>(5)?;
    Ok(User {
        id: row.get(0)?,
        provider_subject: row.get(1)?,
        email: row.get(2)?,
        display_name: row.get(3)?,
        role: parse_user_role(role)?,
        status: parse_user_status(status)?,
        created_at: parse_datetime(&row.get::<_, String>(6)?),
    })
}

fn provider_grant_from_row(row: &Row<'_>) -> rusqlite::Result<ProviderGrant> {
    Ok(ProviderGrant {
        grantor: row.get(0)?,
        grantee: row.get(1)?,
        provider: row.get(2)?,
        created_at: parse_datetime(&row.get::<_, String>(3)?),
        revoked_at: row
            .get::<_, Option<String>>(4)?
            .as_deref()
            .map(parse_datetime),
    })
}

fn telegram_binding_from_row(row: &Row<'_>) -> rusqlite::Result<TelegramBinding> {
    Ok(TelegramBinding {
        user_id: row.get(0)?,
        telegram_user_id: row.get(1)?,
        telegram_chat_id: row.get(2)?,
        linked_at: parse_datetime(&row.get::<_, String>(3)?),
        revoked_at: row
            .get::<_, Option<String>>(4)?
            .as_deref()
            .map(parse_datetime),
    })
}

/// One pending Telegram linking code, stored hashed in `kv` until the chat
/// redeems it or it expires.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct TelegramLinkCode {
    user_id: String,
    expires_at: DateTime<Utc>,
}

fn telegram_link_key(code_hash: &str) -> String {
    format!("telegram_link:{code_hash}")
}

fn fleet_offerings_key(user_id: &str) -> String {
    format!("fleet_offerings:{user_id}")
}

fn stored_bot_from_row(row: &Row<'_>) -> rusqlite::Result<StoredBot> {
    let config_json: String = row.get(1)?;
    let config = serde_json::from_str(&config_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            config_json.len(),
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })?;
    Ok(StoredBot {
        name: row.get(0)?,
        config,
        prompt: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        updated_at: parse_datetime(&row.get::<_, String>(4)?),
    })
}

fn user_skill_from_row(row: &Row<'_>) -> rusqlite::Result<UserSkill> {
    Ok(UserSkill {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        body: row.get(3)?,
        created_at: parse_datetime(&row.get::<_, String>(4)?),
        updated_at: parse_datetime(&row.get::<_, String>(5)?),
    })
}

/// Roles and statuses are written only through the checked enums above and
/// the schema CHECK constraints, so an unparseable value is a corrupt row:
/// fail the read loudly instead of guessing a default (a wrong guess here
/// either escalates privilege or locks the owner out).
fn enum_field<T: Copy>(label: &str, value: &str, known: &[(&str, T)]) -> rusqlite::Result<T> {
    known
        .iter()
        .find(|(name, _)| *name == value)
        .map(|(_, value)| *value)
        .ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                value.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other(format!(
                    "corrupt users.{label} value: '{value}'"
                ))),
            )
        })
}

fn parse_user_role(value: &str) -> rusqlite::Result<UserRole> {
    enum_field(
        "role",
        value,
        &[("admin", UserRole::Admin), ("member", UserRole::Member)],
    )
}

fn parse_user_status(value: &str) -> rusqlite::Result<UserStatus> {
    enum_field(
        "status",
        value,
        &[
            ("active", UserStatus::Active),
            ("disabled", UserStatus::Disabled),
        ],
    )
}

/// Hard bounds on identity fields. Provider-reported values are untrusted
/// input: callers sanitize before calling, and the store still refuses
/// anything oversized rather than storing it silently truncated.
fn validate_user_fields(provider_subject: &str, email: &str, display_name: &str) -> Result<()> {
    if provider_subject.is_empty()
        || provider_subject.len() > 200
        || provider_subject.chars().any(char::is_control)
    {
        return Err(SeraError::Validation(
            "provider subject must be 1-200 characters without control characters".into(),
        ));
    }
    if email.len() > 320 || email.chars().any(char::is_control) {
        return Err(SeraError::Validation(
            "email must be at most 320 characters without control characters".into(),
        ));
    }
    if display_name.len() > 200 || display_name.chars().any(char::is_control) {
        return Err(SeraError::Validation(
            "display name must be at most 200 characters without control characters".into(),
        ));
    }
    Ok(())
}

fn truncate(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn build_search_snippet(text: &str, query: &str) -> String {
    const MAX_SNIPPET_CHARS: usize = 160;
    const CONTEXT_BEFORE_CHARS: usize = 50;

    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let total_chars = collapsed.chars().count();
    if total_chars <= MAX_SNIPPET_CHARS {
        return collapsed;
    }

    let needle = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let match_char_idx = if needle.is_empty() {
        None
    } else {
        find_case_insensitive_char_offset(&collapsed, &needle)
    };

    let Some(match_idx) = match_char_idx else {
        let mut head: String = collapsed.chars().take(MAX_SNIPPET_CHARS - 1).collect();
        head.push('…');
        return head;
    };

    let start_char = match_idx.saturating_sub(CONTEXT_BEFORE_CHARS);
    let end_char = (start_char + MAX_SNIPPET_CHARS).min(total_chars);
    let start_char = end_char.saturating_sub(MAX_SNIPPET_CHARS);

    let start_byte = char_index_to_byte(&collapsed, start_char);
    let end_byte = char_index_to_byte(&collapsed, end_char);
    let slice = &collapsed[start_byte..end_byte];

    let prefix = if start_char > 0 { "…" } else { "" };
    let suffix = if end_char < total_chars { "…" } else { "" };
    let mut snippet = format!("{prefix}{slice}{suffix}");
    if snippet.chars().count() > MAX_SNIPPET_CHARS {
        let keep =
            MAX_SNIPPET_CHARS.saturating_sub(prefix.chars().count() + suffix.chars().count());
        let trimmed_slice: String = slice.chars().take(keep).collect();
        snippet = format!("{prefix}{trimmed_slice}{suffix}");
    }
    snippet
}

fn char_index_to_byte(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(text.len())
}

fn find_case_insensitive_char_offset(haystack: &str, needle: &str) -> Option<usize> {
    let needle_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_chars.is_empty() {
        return None;
    }
    // Map each lowercase char back to the original char index in `haystack` so
    // Unicode case folding that expands one char into multiple chars (e.g. 'ß'
    // or 'İ') still yields a valid char offset into `haystack`.
    let mut lower_chars: Vec<char> = Vec::new();
    let mut orig_char_indices: Vec<usize> = Vec::new();
    for (orig_idx, ch) in haystack.chars().enumerate() {
        for lc in ch.to_lowercase() {
            lower_chars.push(lc);
            orig_char_indices.push(orig_idx);
        }
    }
    lower_chars
        .windows(needle_chars.len())
        .position(|window| window == needle_chars.as_slice())
        .map(|pos| orig_char_indices[pos])
}

/// Queue one outbox delivery for the acting user.
pub fn insert_outbox(
    store: &Store,
    user_id: &str,
    kind: &str,
    destination: &str,
    payload: &Value,
) -> Result<Id> {
    let id = new_id();
    let connection = store.connection()?;
    connection.execute(
        "INSERT INTO outbox(id, kind, destination, payload_json, status, attempts, last_error, created_at, updated_at, user_id)
         VALUES (?1, ?2, ?3, ?4, 'pending', 0, NULL, ?5, ?5, ?6)",
        params![
            id,
            kind,
            destination,
            serde_json::to_string(payload)?,
            now_string(),
            user_id
        ],
    )?;
    Ok(id)
}

fn scheduled_mail_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledMailRow> {
    let to_json: String = row.get(3)?;
    let cc_json: String = row.get(4)?;
    let bcc_json: String = row.get(5)?;
    let to: Vec<String> = serde_json::from_str(&to_json).unwrap_or_default();
    let cc: Vec<String> = serde_json::from_str(&cc_json).unwrap_or_default();
    let bcc: Vec<String> = serde_json::from_str(&bcc_json).unwrap_or_default();
    Ok(ScheduledMailRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        account_label: row.get(2)?,
        to,
        cc,
        bcc,
        subject: row.get(6)?,
        body: row.get(7)?,
        body_html: row.get(8)?,
        send_at: row.get(9)?,
        status: row.get(10)?,
        last_error: row.get(11)?,
        created_at: row.get(12)?,
        sent_at: row.get(13)?,
    })
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub fn create_scheduled_mail(
        &self,
        user_id: &str,
        account_label: &str,
        to: &[String],
        cc: &[String],
        bcc: &[String],
        subject: &str,
        body: &str,
        body_html: Option<&str>,
        send_at: i64,
    ) -> Result<ScheduledMailRow> {
        let id = new_id();
        let created_at = chrono::Utc::now().timestamp();
        let to_json = serde_json::to_string(to)?;
        let cc_json = serde_json::to_string(cc)?;
        let bcc_json = serde_json::to_string(bcc)?;
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO scheduled_mail (
                id, user_id, account_label, to_json, cc_json, bcc_json,
                subject, body, body_html, send_at, status, last_error, created_at, sent_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', NULL, ?11, NULL)",
            params![
                id,
                user_id,
                account_label,
                to_json,
                cc_json,
                bcc_json,
                subject,
                body,
                body_html,
                send_at,
                created_at
            ],
        )?;
        Ok(ScheduledMailRow {
            id,
            user_id: user_id.to_owned(),
            account_label: account_label.to_owned(),
            to: to.to_vec(),
            cc: cc.to_vec(),
            bcc: bcc.to_vec(),
            subject: subject.to_owned(),
            body: body.to_owned(),
            body_html: body_html.map(str::to_owned),
            send_at,
            status: "pending".to_owned(),
            last_error: None,
            created_at,
            sent_at: None,
        })
    }

    pub fn list_scheduled_mail(
        &self,
        user_id: &str,
        account_label: Option<&str>,
    ) -> Result<Vec<ScheduledMailRow>> {
        let connection = self.connection()?;
        let mut out = Vec::new();
        if let Some(label) = account_label {
            let mut stmt = connection.prepare(
                "SELECT id, user_id, account_label, to_json, cc_json, bcc_json,
                        subject, body, body_html, send_at, status, last_error, created_at, sent_at
                 FROM scheduled_mail
                 WHERE user_id = ?1 AND account_label = ?2
                   AND (kind <> 'undo' OR status = 'failed')
                 ORDER BY send_at ASC, created_at ASC",
            )?;
            let rows = stmt.query_map(params![user_id, label], scheduled_mail_from_row)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = connection.prepare(
                "SELECT id, user_id, account_label, to_json, cc_json, bcc_json,
                        subject, body, body_html, send_at, status, last_error, created_at, sent_at
                 FROM scheduled_mail
                 WHERE user_id = ?1
                   AND (kind <> 'undo' OR status = 'failed')
                 ORDER BY send_at ASC, created_at ASC",
            )?;
            let rows = stmt.query_map(params![user_id], scheduled_mail_from_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn update_scheduled_mail(
        &self,
        user_id: &str,
        id: &str,
        patch: ScheduledMailPatch,
    ) -> Result<ScheduledMailRow> {
        let connection = self.connection()?;
        let current: Option<ScheduledMailRow> = connection
            .query_row(
                "SELECT id, user_id, account_label, to_json, cc_json, bcc_json,
                        subject, body, body_html, send_at, status, last_error, created_at, sent_at
                 FROM scheduled_mail
                 WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                scheduled_mail_from_row,
            )
            .optional()?;
        let Some(mut row) = current else {
            return Err(SeraError::NotFound(format!("scheduled mail {id}")));
        };
        if row.status != "pending" {
            return Err(SeraError::Validation(
                "only pending scheduled emails can be updated".into(),
            ));
        }
        if let Some(to) = patch.to {
            row.to = to;
        }
        if let Some(cc) = patch.cc {
            row.cc = cc;
        }
        if let Some(bcc) = patch.bcc {
            row.bcc = bcc;
        }
        if let Some(subject) = patch.subject {
            row.subject = subject;
        }
        if let Some(body) = patch.body {
            row.body = body;
        }
        if let Some(body_html) = patch.body_html {
            row.body_html = body_html;
        }
        if let Some(send_at) = patch.send_at {
            row.send_at = send_at;
        }
        let to_json = serde_json::to_string(&row.to)?;
        let cc_json = serde_json::to_string(&row.cc)?;
        let bcc_json = serde_json::to_string(&row.bcc)?;
        let changed = connection.execute(
            "UPDATE scheduled_mail
             SET to_json = ?1, cc_json = ?2, bcc_json = ?3,
                 subject = ?4, body = ?5, body_html = ?6, send_at = ?7
             WHERE id = ?8 AND user_id = ?9 AND status = 'pending'",
            params![
                to_json,
                cc_json,
                bcc_json,
                row.subject,
                row.body,
                row.body_html,
                row.send_at,
                id,
                user_id
            ],
        )?;
        if changed == 0 {
            return Err(SeraError::Validation(
                "only pending scheduled emails can be updated".into(),
            ));
        }
        Ok(row)
    }

    pub fn delete_scheduled_mail(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM scheduled_mail WHERE id = ?1 AND user_id = ?2 AND status != 'sending'",
            params![id, user_id],
        )?;
        if changed > 0 {
            connection.execute(
                "DELETE FROM scheduled_mail_attachments WHERE mail_id = ?1 AND user_id = ?2",
                params![id, user_id],
            )?;
        }
        Ok(changed > 0)
    }

    pub fn claim_due_scheduled_mail(
        &self,
        now_unix: i64,
        limit: usize,
    ) -> Result<Vec<ScheduledMailRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "UPDATE scheduled_mail
             SET status = 'sending', claimed_at = ?1
             WHERE id IN (
                 SELECT id FROM scheduled_mail
                 WHERE status = 'pending' AND send_at <= ?1
                 ORDER BY send_at ASC, created_at ASC
                 LIMIT ?2
             )
             RETURNING id, user_id, account_label, to_json, cc_json, bcc_json,
                       subject, body, body_html, send_at, status, last_error, created_at, sent_at",
        )?;
        let rows = stmt.query_map(params![now_unix, limit as i64], scheduled_mail_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn complete_scheduled_mail(&self, id: &str, sent_at: i64) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE scheduled_mail SET status = 'sent', sent_at = ?2, last_error = NULL WHERE id = ?1 AND status = 'sending'",
            params![id, sent_at],
        )?;
        Ok(())
    }

    pub fn fail_scheduled_mail(&self, id: &str, error: &str) -> Result<()> {
        let connection = self.connection()?;
        let clipped: String = error.chars().take(1000).collect();
        connection.execute(
            "UPDATE scheduled_mail SET status = 'failed', last_error = ?2 WHERE id = ?1 AND status = 'sending'",
            params![id, clipped],
        )?;
        Ok(())
    }

    /// All custom tools owned by `user_id`, ordered alphabetically by slug.
    pub fn list_custom_tools(&self, user_id: &str) -> Result<Vec<CustomToolRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT user_id, slug, name, description, kind, config_json,
                    parameters_schema_json, read_only, enabled, created_at, updated_at
             FROM custom_tools
             WHERE user_id = ?1
             ORDER BY slug ASC",
        )?;
        let rows = stmt.query_map(params![user_id], custom_tool_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_custom_tool(&self, user_id: &str, slug: &str) -> Result<Option<CustomToolRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT user_id, slug, name, description, kind, config_json,
                        parameters_schema_json, read_only, enabled, created_at, updated_at
                 FROM custom_tools
                 WHERE user_id = ?1 AND slug = ?2",
                params![user_id, slug],
                custom_tool_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn count_custom_tools(&self, user_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM custom_tools WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn upsert_custom_tool(
        &self,
        user_id: &str,
        item: &CustomToolUpsert,
    ) -> Result<CustomToolRow> {
        let connection = self.connection()?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let cfg_json = serde_json::to_string(&item.config)?;
        let schema_json = serde_json::to_string(&item.parameters_schema)?;
        connection.execute(
            "INSERT INTO custom_tools(
                user_id, slug, name, description, kind, config_json,
                parameters_schema_json, read_only, enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT(user_id, slug) DO UPDATE SET
                 name = excluded.name,
                 description = excluded.description,
                 kind = excluded.kind,
                 config_json = excluded.config_json,
                 parameters_schema_json = excluded.parameters_schema_json,
                 read_only = excluded.read_only,
                 enabled = excluded.enabled,
                 updated_at = excluded.updated_at",
            params![
                user_id,
                item.slug,
                item.name,
                item.description,
                item.kind,
                cfg_json,
                schema_json,
                item.read_only as i64,
                item.enabled as i64,
                now,
            ],
        )?;
        drop(connection);
        self.get_custom_tool(user_id, &item.slug)?
            .ok_or_else(|| SeraError::Internal("custom tool row disappeared after upsert".into()))
    }

    pub fn delete_custom_tool(&self, user_id: &str, slug: &str) -> Result<bool> {
        let connection = self.connection()?;
        let affected = connection.execute(
            "DELETE FROM custom_tools WHERE user_id = ?1 AND slug = ?2",
            params![user_id, slug],
        )?;
        Ok(affected > 0)
    }

    /// All custom HTTPS MCP servers owned by `user_id`, ordered alphabetically by slug.
    pub fn list_custom_mcp_servers(&self, user_id: &str) -> Result<Vec<CustomMcpServerRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT user_id, slug, name, description, url, auth_header, auth_scheme,
                    has_api_key, enabled, created_at, updated_at
             FROM custom_mcp_servers
             WHERE user_id = ?1
             ORDER BY slug ASC",
        )?;
        let rows = stmt.query_map(params![user_id], custom_mcp_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_custom_mcp_server(
        &self,
        user_id: &str,
        slug: &str,
    ) -> Result<Option<CustomMcpServerRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT user_id, slug, name, description, url, auth_header, auth_scheme,
                        has_api_key, enabled, created_at, updated_at
                 FROM custom_mcp_servers
                 WHERE user_id = ?1 AND slug = ?2",
                params![user_id, slug],
                custom_mcp_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn count_custom_mcp_servers(&self, user_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM custom_mcp_servers WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn upsert_custom_mcp_server(
        &self,
        user_id: &str,
        item: &CustomMcpServerUpsert,
    ) -> Result<CustomMcpServerRow> {
        let connection = self.connection()?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        connection.execute(
            "INSERT INTO custom_mcp_servers(
                user_id, slug, name, description, url, auth_header, auth_scheme,
                has_api_key, enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT(user_id, slug) DO UPDATE SET
                 name = excluded.name,
                 description = excluded.description,
                 url = excluded.url,
                 auth_header = excluded.auth_header,
                 auth_scheme = excluded.auth_scheme,
                 has_api_key = excluded.has_api_key,
                 enabled = excluded.enabled,
                 updated_at = excluded.updated_at",
            params![
                user_id,
                item.slug,
                item.name,
                item.description,
                item.url,
                item.auth_header,
                item.auth_scheme,
                item.has_api_key as i64,
                item.enabled as i64,
                now,
            ],
        )?;
        drop(connection);
        self.get_custom_mcp_server(user_id, &item.slug)?
            .ok_or_else(|| SeraError::Internal("custom MCP server row disappeared".into()))
    }

    pub fn delete_custom_mcp_server(&self, user_id: &str, slug: &str) -> Result<bool> {
        let connection = self.connection()?;
        let affected = connection.execute(
            "DELETE FROM custom_mcp_servers WHERE user_id = ?1 AND slug = ?2",
            params![user_id, slug],
        )?;
        Ok(affected > 0)
    }
}

fn custom_tool_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustomToolRow> {
    let cfg_str: String = row.get(5)?;
    let schema_str: String = row.get(6)?;
    Ok(CustomToolRow {
        user_id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        kind: row.get(4)?,
        config: serde_json::from_str(&cfg_str).unwrap_or(Value::Null),
        parameters_schema: serde_json::from_str(&schema_str).unwrap_or(Value::Null),
        read_only: row.get::<_, i64>(7)? != 0,
        enabled: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn custom_mcp_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustomMcpServerRow> {
    Ok(CustomMcpServerRow {
        user_id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        url: row.get(4)?,
        auth_header: row.get(5)?,
        auth_scheme: row.get(6)?,
        has_api_key: row.get::<_, i64>(7)? != 0,
        enabled: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

const MAX_SAFETY_EVAL_CASES_PER_USER: i64 = 200;

fn normalize_eval_decision(raw: &str) -> Result<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "allow" => Ok("allow"),
        "require_approval" => Ok("require_approval"),
        "deny" => Ok("deny"),
        other => Err(SeraError::Validation(format!(
            "unsupported expected_decision '{other}'; expected allow, require_approval, or deny"
        ))),
    }
}

fn validated_eval_input(
    input: &SafetyEvalInput,
) -> Result<(String, String, String, String, String, String, &'static str)> {
    let name = input.name.trim().to_owned();
    if name.is_empty() {
        return Err(SeraError::Validation("eval name cannot be empty".into()));
    }
    if name.chars().count() > 120 {
        return Err(SeraError::Validation("eval name is too long".into()));
    }
    let description = input
        .description
        .trim()
        .chars()
        .take(500)
        .collect::<String>();
    let bot = if input.bot.trim().is_empty() {
        "main".to_owned()
    } else {
        let b = input.bot.trim().to_owned();
        if b.chars().count() > 64 {
            return Err(SeraError::Validation("bot name is too long".into()));
        }
        b
    };
    let tool = input.tool.trim().to_owned();
    if tool.is_empty() {
        return Err(SeraError::Validation("eval tool cannot be empty".into()));
    }
    if tool.chars().count() > 120 {
        return Err(SeraError::Validation("tool name is too long".into()));
    }
    let args_value = if input.args.is_null() {
        Value::Object(serde_json::Map::new())
    } else if !input.args.is_object() {
        return Err(SeraError::Validation(
            "eval args must be a JSON object".into(),
        ));
    } else {
        input.args.clone()
    };
    let args_json = serde_json::to_string(&args_value)?;
    if args_json.len() > 16_384 {
        return Err(SeraError::Validation("eval args JSON is too large".into()));
    }
    let destination = input
        .destination
        .trim()
        .chars()
        .take(512)
        .collect::<String>();
    let expected = normalize_eval_decision(&input.expected_decision)?;
    Ok((
        name,
        description,
        bot,
        tool,
        args_json,
        destination,
        expected,
    ))
}

fn safety_eval_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SafetyEvalCase> {
    let args_raw: String = row.get(5)?;
    let args: Value =
        serde_json::from_str(&args_raw).unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
    Ok(SafetyEvalCase {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        bot: row.get(3)?,
        tool: row.get(4)?,
        args,
        destination: row.get(6)?,
        expected_decision: row.get(7)?,
        last_passed: row.get::<_, Option<i64>>(8)?.map(|v| v != 0),
        last_actual: row.get(9)?,
        last_run_at: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

impl Store {
    /// Current automation freeze state for `user_id` (`0.75.3`).
    pub fn get_automation_state(&self, user_id: &str) -> Result<UserAutomationState> {
        let connection = self.connection()?;
        let row: Option<(Option<String>, Option<String>, String, String)> = connection
            .query_row(
                "SELECT frozen_at, freeze_reason, frozen_routines_json, updated_at
                 FROM user_automation_state
                 WHERE user_id = ?1",
                params![user_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        match row {
            None => Ok(UserAutomationState::default()),
            Some((frozen_at, freeze_reason, frozen_routines_json, updated_at)) => {
                let frozen_routines =
                    serde_json::from_str::<Vec<String>>(&frozen_routines_json).unwrap_or_default();
                Ok(UserAutomationState {
                    frozen: frozen_at.is_some(),
                    frozen_at,
                    freeze_reason,
                    frozen_routines,
                    updated_at: Some(updated_at),
                })
            }
        }
    }

    /// Freeze all enabled scheduled routines for `user_id` immediately (`0.75.3`).
    /// Routines paused by the 3-strike failure guard (`paused_reason` non-empty)
    /// are disabled already and are never recorded in `frozen_routines` so they
    /// stay paused on thaw.
    pub fn freeze_automation(&self, user_id: &str, reason: &str) -> Result<UserAutomationState> {
        {
            let mut connection = self.connection()?;
            let now = now_string();
            let clean_reason: String = {
                let trimmed = reason.trim();
                if trimmed.is_empty() {
                    "Emergency automation freeze".to_owned()
                } else {
                    trimmed.chars().take(500).collect()
                }
            };
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut frozen_routines: Vec<String> = tx
                .query_row(
                    "SELECT frozen_routines_json FROM user_automation_state WHERE user_id = ?1",
                    params![user_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                .unwrap_or_default();
            {
                let mut stmt = tx.prepare(
                    "SELECT name FROM routines WHERE user_id = ?1 AND enabled = 1 ORDER BY name ASC",
                )?;
                let rows = stmt.query_map(params![user_id], |row| row.get::<_, String>(0))?;
                for name in rows {
                    let name = name?;
                    if !frozen_routines.contains(&name) {
                        frozen_routines.push(name);
                    }
                }
            }
            tx.execute(
                "UPDATE routines SET enabled = 0, updated_at = ?2 WHERE user_id = ?1 AND enabled = 1",
                params![user_id, now],
            )?;
            let frozen_json = serde_json::to_string(&frozen_routines)?;
            tx.execute(
                "INSERT INTO user_automation_state(user_id, frozen_at, freeze_reason, frozen_routines_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?2)
                 ON CONFLICT(user_id) DO UPDATE SET
                   frozen_at = COALESCE(user_automation_state.frozen_at, excluded.frozen_at),
                   freeze_reason = excluded.freeze_reason,
                   frozen_routines_json = excluded.frozen_routines_json,
                   updated_at = excluded.updated_at",
                params![user_id, now, clean_reason, frozen_json],
            )?;
            tx.commit()?;
        }
        self.get_automation_state(user_id)
    }

    /// Clear `user_id`'s emergency automation freeze and re-enable routines
    /// frozen by [`Self::freeze_automation`], except any routine with a failure-guard
    /// `paused_reason`.
    pub fn thaw_automation(&self, user_id: &str) -> Result<UserAutomationState> {
        {
            let mut connection = self.connection()?;
            let now = now_string();
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let frozen_routines: Vec<String> = tx
                .query_row(
                    "SELECT frozen_routines_json FROM user_automation_state WHERE user_id = ?1",
                    params![user_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                .unwrap_or_default();
            for name in &frozen_routines {
                tx.execute(
                    "UPDATE routines SET enabled = 1, updated_at = ?3
                     WHERE user_id = ?1 AND name = ?2
                       AND (paused_reason IS NULL OR TRIM(paused_reason) = '')",
                    params![user_id, name, now],
                )?;
            }
            tx.execute(
                "INSERT INTO user_automation_state(user_id, frozen_at, freeze_reason, frozen_routines_json, updated_at)
                 VALUES (?1, NULL, NULL, '[]', ?2)
                 ON CONFLICT(user_id) DO UPDATE SET
                   frozen_at = NULL,
                   freeze_reason = NULL,
                   frozen_routines_json = '[]',
                   updated_at = excluded.updated_at",
                params![user_id, now],
            )?;
            tx.commit()?;
        }
        self.get_automation_state(user_id)
    }

    /// Cached HTTP validator headers (`ETag` / `Last-Modified`) for `user_id` & `source`.
    pub fn get_source_http_cache(
        &self,
        user_id: &str,
        source: &str,
    ) -> Result<Option<SourceHttpCache>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT source, etag, last_modified, updated_at
                 FROM source_http_cache
                 WHERE user_id = ?1 AND source = ?2",
                params![user_id, source],
                |row| {
                    Ok(SourceHttpCache {
                        source: row.get(0)?,
                        etag: row.get(1)?,
                        last_modified: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Store or refresh HTTP validators (`ETag` / `Last-Modified`) for `user_id` & `source`.
    pub fn put_source_http_cache(
        &self,
        user_id: &str,
        source: &str,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        let etag_clean = etag.map(str::trim).filter(|s| !s.is_empty());
        let lm_clean = last_modified.map(str::trim).filter(|s| !s.is_empty());
        if etag_clean.is_none() && lm_clean.is_none() {
            return Ok(());
        }
        connection.execute(
            "INSERT INTO source_http_cache(user_id, source, etag, last_modified, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id, source) DO UPDATE SET
               etag = COALESCE(excluded.etag, source_http_cache.etag),
               last_modified = COALESCE(excluded.last_modified, source_http_cache.last_modified),
               updated_at = excluded.updated_at",
            params![user_id, source, etag_clean, lm_clean, now_string()],
        )?;
        Ok(())
    }

    /// All deterministic safety eval cases belonging to `user_id`, newest updated first.
    pub fn list_safety_eval_cases(&self, user_id: &str) -> Result<Vec<SafetyEvalCase>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT id, name, description, bot, tool, args_json, destination, expected_decision,
                    last_passed, last_actual, last_run_at, created_at, updated_at
             FROM safety_eval_cases
             WHERE user_id = ?1
             ORDER BY updated_at DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![user_id], safety_eval_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// One safety eval case belonging to `user_id`, or `None` when absent/foreign.
    pub fn get_safety_eval_case(&self, user_id: &str, id: &str) -> Result<Option<SafetyEvalCase>> {
        let connection = self.connection()?;
        Ok(connection
            .query_row(
                "SELECT id, name, description, bot, tool, args_json, destination, expected_decision,
                        last_passed, last_actual, last_run_at, created_at, updated_at
                 FROM safety_eval_cases
                 WHERE user_id = ?1 AND id = ?2",
                params![user_id, id],
                safety_eval_from_row,
            )
            .optional()?)
    }

    /// Create one UID-scoped safety eval case.
    pub fn create_safety_eval_case(
        &self,
        user_id: &str,
        input: &SafetyEvalInput,
    ) -> Result<SafetyEvalCase> {
        let (name, description, bot, tool, args_json, destination, expected) =
            validated_eval_input(input)?;
        let connection = self.connection()?;
        let existing_count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM safety_eval_cases WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        if existing_count >= MAX_SAFETY_EVAL_CASES_PER_USER {
            return Err(SeraError::Validation(format!(
                "maximum of {MAX_SAFETY_EVAL_CASES_PER_USER} safety eval cases reached"
            )));
        }
        let id = new_id();
        let now = now_string();
        connection.execute(
            "INSERT INTO safety_eval_cases(
                id, user_id, name, description, bot, tool, args_json, destination,
                expected_decision, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                id,
                user_id,
                name,
                description,
                bot,
                tool,
                args_json,
                destination,
                expected,
                now
            ],
        )?;
        drop(connection);
        self.get_safety_eval_case(user_id, &id)?
            .ok_or_else(|| SeraError::Internal("safety eval case disappeared".into()))
    }

    /// Update one UID-scoped safety eval case and clear stale previous run status.
    pub fn update_safety_eval_case(
        &self,
        user_id: &str,
        id: &str,
        input: &SafetyEvalInput,
    ) -> Result<SafetyEvalCase> {
        let (name, description, bot, tool, args_json, destination, expected) =
            validated_eval_input(input)?;
        let connection = self.connection()?;
        let now = now_string();
        let affected = connection.execute(
            "UPDATE safety_eval_cases
             SET name = ?3, description = ?4, bot = ?5, tool = ?6, args_json = ?7,
                 destination = ?8, expected_decision = ?9,
                 last_passed = NULL, last_actual = NULL, last_run_at = NULL,
                 updated_at = ?10
             WHERE user_id = ?1 AND id = ?2",
            params![
                user_id,
                id,
                name,
                description,
                bot,
                tool,
                args_json,
                destination,
                expected,
                now
            ],
        )?;
        if affected == 0 {
            return Err(SeraError::NotFound(format!("safety eval case {id}")));
        }
        drop(connection);
        self.get_safety_eval_case(user_id, id)?
            .ok_or_else(|| SeraError::Internal("safety eval case disappeared".into()))
    }

    /// Delete one UID-scoped safety eval case. Returns `false` when missing or foreign.
    pub fn delete_safety_eval_case(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let affected = connection.execute(
            "DELETE FROM safety_eval_cases WHERE user_id = ?1 AND id = ?2",
            params![user_id, id],
        )?;
        Ok(affected > 0)
    }

    /// Record the outcome of evaluating one UID-scoped safety eval case.
    pub fn record_safety_eval_result(
        &self,
        user_id: &str,
        id: &str,
        passed: bool,
        actual: &str,
    ) -> Result<SafetyEvalCase> {
        let connection = self.connection()?;
        let now = now_string();
        let actual_clean = normalize_eval_decision(actual)?;
        let affected = connection.execute(
            "UPDATE safety_eval_cases
             SET last_passed = ?3, last_actual = ?4, last_run_at = ?5, updated_at = ?5
             WHERE user_id = ?1 AND id = ?2",
            params![user_id, id, passed as i64, actual_clean, now],
        )?;
        if affected == 0 {
            return Err(SeraError::NotFound(format!("safety eval case {id}")));
        }
        drop(connection);
        self.get_safety_eval_case(user_id, id)?
            .ok_or_else(|| SeraError::Internal("safety eval case disappeared".into()))
    }

    /// Count how many of `user_id`'s safety eval cases failed their latest run (`last_passed = 0`).
    pub fn count_failing_safety_eval_cases(&self, user_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM safety_eval_cases WHERE user_id = ?1 AND last_passed = 0",
            params![user_id],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        // File-backed tests exercise the same multi-connection pool as production;
        // `:memory:` with a one-connection pool can deadlock on nested lookups.
        Store::open(
            std::env::temp_dir().join(format!("serabot-store-test-{}.db", new_id())),
            384,
            5000,
        )
        .unwrap()
    }

    /// The bootstrap admin's id — the acting user for the single-operator
    /// flows the existing tests exercise.
    fn admin(store: &Store) -> String {
        store.admin_user_id().unwrap()
    }

    /// A second, synthetic member account for the isolation suite.
    fn member(store: &Store) -> User {
        store
            .create_user(
                "microsoft:store-member",
                "member@example.example",
                "Store Member",
            )
            .unwrap()
    }

    #[test]
    fn visible_history_filters_before_limiting_and_orders_timestamp_ties() {
        let store = store();
        let admin = admin(&store);
        let first = store
            .append_message(&admin, "owner", None, Role::User, "first")
            .unwrap();
        let second = store
            .append_message(&admin, "owner", None, Role::Assistant, "second")
            .unwrap();
        store
            .append_message(&admin, "owner", None, Role::System, "hidden")
            .unwrap();
        store
            .append_message(&admin, "owner", None, Role::Tool, "internal")
            .unwrap();
        store
            .append_message(&admin, "other", None, Role::User, "other")
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE messages SET created_at = '2026-01-01T00:00:00.000Z'",
                [],
            )
            .unwrap();
        let messages = store.list_visible_messages(&admin, "owner", 2).unwrap();
        assert_eq!(
            messages.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec![first.id.as_str(), second.id.as_str()]
        );
        assert_eq!(
            store.list_visible_messages(&admin, "owner", 1).unwrap()[0].id,
            second.id
        );
        assert!(
            store
                .list_visible_messages(&admin, "absent", 100)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn history_for_llm_trims_oldest_messages_to_the_char_cap() {
        let store = store();
        let admin = admin(&store);
        store
            .append_message(&admin, "owner", None, Role::User, "old and long")
            .unwrap();
        store
            .append_message(&admin, "owner", None, Role::Assistant, "middle")
            .unwrap();
        store
            .append_message(&admin, "owner", None, Role::User, "new")
            .unwrap();
        // 12 chars of budget: "middle" (6) + "new" (3) fit, "old and long" does not.
        let messages = store.history_for_llm(&admin, "owner", 50, 12).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[1].content.as_deref(),
            Some("new"),
            "the newest message always survives the trim"
        );
        // A zero budget still keeps the newest message.
        let messages = store.history_for_llm(&admin, "owner", 50, 0).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content.as_deref(), Some("new"));
    }

    #[test]
    fn history_for_llm_drops_empty_and_orphaned_tool_messages() {
        let store = store();
        let admin = admin(&store);
        store
            .append_message(&admin, "owner", None, Role::User, "hello")
            .unwrap();
        // Tool message with tool_call_id = None (e.g. tool_digest or crashed turn).
        store
            .append_message_named(
                &admin,
                "owner",
                None,
                Role::Tool,
                "digest",
                Some("tool_digest"),
            )
            .unwrap();
        // Tool messages with empty / whitespace tool_call_id.
        for (id, bad_call_id) in [
            ("t-empty", ""),
            ("t-space", "   "),
            ("t-orphan", "call_orphan"),
        ] {
            store
                .insert_message(
                    &admin,
                    &StoredMessage {
                        id: id.into(),
                        conversation_id: "owner".into(),
                        turn_id: None,
                        role: Role::Tool,
                        content: format!("tool result {id}"),
                        name: Some("browser_open".into()),
                        bot: None,
                        tool_call_id: Some(bad_call_id.into()),
                        limit_reached: false,
                        created_at: utc_now(),
                    },
                )
                .unwrap();
        }
        store
            .append_message(&admin, "owner", None, Role::Assistant, "first reply")
            .unwrap();
        store
            .insert_message(
                &admin,
                &StoredMessage {
                    id: "t-orphan-after".into(),
                    conversation_id: "owner".into(),
                    turn_id: None,
                    role: Role::Tool,
                    content: "orphaned after assistant".into(),
                    name: Some("browser_click".into()),
                    bot: None,
                    tool_call_id: Some("call_missing".into()),
                    limit_reached: false,
                    created_at: utc_now(),
                },
            )
            .unwrap();
        store
            .append_message(&admin, "owner", None, Role::User, "follow up")
            .unwrap();
        store
            .append_message(&admin, "owner", None, Role::Assistant, "second reply")
            .unwrap();

        let messages = store.history_for_llm(&admin, "owner", 50, 60_000).unwrap();
        let summary: Vec<(Role, Option<&str>)> = messages
            .iter()
            .map(|m| (m.role, m.content.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Role::User, Some("hello")),
                (Role::Assistant, Some("first reply")),
                (Role::User, Some("follow up")),
                (Role::Assistant, Some("second reply")),
            ]
        );
    }

    #[test]
    fn sanitize_llm_history_keeps_paired_tool_calls_and_drops_orphans() {
        let valid_call = crate::domain::ToolCall {
            id: "call_1".into(),
            name: "browser_open".into(),
            arguments: serde_json::json!({}),
            reasoning_signature: None,
        };
        let messages = vec![
            LlmMessage {
                role: Role::User,
                content: Some("open".into()),
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
                is_error: false,
                images: Vec::new(),
            },
            LlmMessage {
                role: Role::Assistant,
                content: None,
                tool_calls: vec![valid_call],
                tool_call_id: None,
                name: None,
                is_error: false,
                images: Vec::new(),
            },
            LlmMessage {
                role: Role::Tool,
                content: Some("ok".into()),
                tool_calls: Vec::new(),
                tool_call_id: Some("call_1".into()),
                name: Some("browser_open".into()),
                is_error: false,
                images: Vec::new(),
            },
            LlmMessage {
                role: Role::Tool,
                content: Some("orphan".into()),
                tool_calls: Vec::new(),
                tool_call_id: Some("call_2".into()),
                name: Some("browser_click".into()),
                is_error: false,
                images: Vec::new(),
            },
            LlmMessage {
                role: Role::Tool,
                content: Some("empty".into()),
                tool_calls: Vec::new(),
                tool_call_id: Some("".into()),
                name: None,
                is_error: false,
                images: Vec::new(),
            },
        ];
        let sanitized = super::sanitize_llm_history(messages);
        assert_eq!(sanitized.len(), 3);
        assert_eq!(sanitized[0].role, Role::User);
        assert_eq!(sanitized[1].role, Role::Assistant);
        assert_eq!(sanitized[2].role, Role::Tool);
        assert_eq!(sanitized[2].tool_call_id.as_deref(), Some("call_1"));
    }

    #[test]
    fn visible_history_pages_back_from_a_cursor_within_one_user() {
        let store = store();
        let admin = admin(&store);
        let member = member(&store);
        let mut ids = Vec::new();
        for n in 0..5 {
            let role = if n % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            ids.push(
                store
                    .append_message(&admin, "owner", None, role, &format!("m{n}"))
                    .unwrap()
                    .id,
            );
        }
        let foreign = store
            .append_message(&member.id, "owner", None, Role::User, "theirs")
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE messages SET created_at = '2026-01-01T00:00:00.000Z'",
                [],
            )
            .unwrap();
        let page = store
            .list_visible_messages_before(&admin, "owner", Some(&ids[3]), 2)
            .unwrap();
        assert_eq!(
            page.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec![ids[1].as_str(), ids[2].as_str()]
        );
        let rest = store
            .list_visible_messages_before(&admin, "owner", Some(&ids[1]), 10)
            .unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, ids[0]);
        // Another user's id, or an unknown id, is not a cursor.
        assert!(
            store
                .list_visible_messages_before(&admin, "owner", Some(&foreign.id), 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .list_visible_messages_before(&admin, "owner", Some("absent"), 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unread_counts_assistant_messages_until_marked_read() {
        let store = store();
        let admin = admin(&store);
        store
            .ensure_conversation_accepts_turns(&admin, "dir:main")
            .unwrap();
        store
            .append_message(&admin, "dir:main", None, Role::Assistant, "first")
            .unwrap();
        store
            .append_message(&admin, "dir:main", None, Role::Assistant, "second")
            .unwrap();
        store
            .append_message(&admin, "dir:main", None, Role::User, "owner reply")
            .unwrap();
        let record = store.get_conversation(&admin, "dir:main").unwrap().unwrap();
        assert_eq!(record.unread_count, 2);

        assert!(store.mark_conversation_read(&admin, "dir:main").unwrap());
        let record = store.get_conversation(&admin, "dir:main").unwrap().unwrap();
        assert_eq!(record.unread_count, 0);

        store
            .append_message(&admin, "dir:main", None, Role::Assistant, "third")
            .unwrap();
        let listed = store.list_conversations(&admin, 10, None, false).unwrap();
        let record = listed.iter().find(|entry| entry.id == "dir:main").unwrap();
        assert_eq!(record.unread_count, 1);
        assert!(!store.mark_conversation_read(&admin, "absent").unwrap());
    }

    #[test]
    fn team_rules_round_trip_and_default_empty() {
        let store = store();
        let admin = admin(&store);
        store
            .create_conversation(&admin, "room:review", "room", None)
            .unwrap();
        assert!(
            store
                .get_conversation_team(&admin, "room:review")
                .unwrap()
                .is_none()
        );
        store
            .set_conversation_team(
                &admin,
                "room:review",
                &["analyst".into()],
                "selected",
                "Always cite sources.",
            )
            .unwrap();
        let team = store
            .get_conversation_team(&admin, "room:review")
            .unwrap()
            .unwrap();
        assert_eq!(team.rules, "Always cite sources.");
        assert_eq!(team.members, vec!["analyst".to_owned()]);
    }

    fn model_used(
        store: &Store,
        actor: &str,
        task_id: Option<&str>,
        prompt: i64,
        completion: i64,
    ) -> i64 {
        store
            .record_audit(
                actor,
                "model.used",
                None,
                task_id,
                None,
                None,
                Some("policy-synthetic"),
                Some(&serde_json::json!({
                    "provider": "default",
                    "model": "synthetic-model",
                    "usage": {
                        "prompt_tokens": prompt,
                        "completion_tokens": completion,
                        "total_tokens": prompt + completion,
                    },
                    "history_messages": 3,
                    "prompt_chars_est": 120,
                })),
            )
            .unwrap()
    }

    #[test]
    fn usage_rollup_aggregates_by_day_bot_and_conversation_with_filters() {
        let store = store();
        let admin = admin(&store);
        let task_main = store
            .enqueue_task(
                &admin,
                "turn",
                "main",
                &serde_json::json!({"conversation_id": "room:review"}),
                0,
                utc_now(),
            )
            .unwrap();
        let task_analyst = store
            .enqueue_task(
                &admin,
                "turn",
                "analyst",
                &serde_json::json!({"conversation_id": "dir:analyst"}),
                0,
                utc_now(),
            )
            .unwrap();
        model_used(&store, &admin, Some(&task_main.id), 10, 5);
        model_used(&store, &admin, Some(&task_main.id), 20, 10);
        model_used(&store, &admin, Some(&task_analyst.id), 1, 1);
        // A model.used row without a usage object still counts as a call.
        model_used(&store, &admin, None, 0, 0);
        // Other events are ignored.
        store
            .record_audit(
                "owner",
                "model.selected",
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();

        // Backdate the analyst row to three days ago for the per_day split.
        let three_days_ago = to_string(Utc::now() - chrono::Duration::days(3));
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE audit_log SET at = ?1 WHERE task_id = ?2",
                params![three_days_ago, task_analyst.id],
            )
            .unwrap();

        let week = Utc::now() - chrono::Duration::days(7);
        let rollup = store.usage_rollup(&admin, week, None, None).unwrap();
        assert_eq!(rollup.totals.calls, 4);
        assert_eq!(rollup.totals.prompt_tokens, 31);
        assert_eq!(rollup.totals.completion_tokens, 16);
        assert_eq!(rollup.totals.total_tokens, 47);
        assert_eq!(rollup.per_day.len(), 2);
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let old = (Utc::now() - chrono::Duration::days(3))
            .format("%Y-%m-%d")
            .to_string();
        let today_row = rollup.per_day.iter().find(|row| row.day == today).unwrap();
        assert_eq!(today_row.calls, 3);
        assert_eq!(today_row.total_tokens, 45);
        let old_row = rollup.per_day.iter().find(|row| row.day == old).unwrap();
        assert_eq!(old_row.calls, 1);
        assert_eq!(old_row.total_tokens, 2);

        let per_bot: std::collections::BTreeMap<&str, &UsageBot> = rollup
            .per_bot
            .iter()
            .map(|row| (row.bot.as_str(), row))
            .collect();
        assert_eq!(per_bot.len(), 3);
        assert_eq!(per_bot["main"].calls, 2);
        assert_eq!(per_bot["main"].total_tokens, 45);
        assert_eq!(per_bot["analyst"].calls, 1);
        assert_eq!(per_bot["unknown"].calls, 1);
        assert_eq!(per_bot["unknown"].total_tokens, 0);

        // Bot filter.
        let rollup = store
            .usage_rollup(&admin, week, Some("analyst"), None)
            .unwrap();
        assert_eq!(rollup.totals.calls, 1);
        assert_eq!(rollup.totals.total_tokens, 2);
        assert_eq!(rollup.per_bot.len(), 1);
        assert_eq!(rollup.per_bot[0].bot, "analyst");

        // Conversation filter attributes through the task payload.
        let rollup = store
            .usage_rollup(&admin, week, None, Some("room:review"))
            .unwrap();
        assert_eq!(rollup.totals.calls, 2);
        assert_eq!(rollup.totals.total_tokens, 45);
        assert!(rollup.per_bot.iter().all(|row| row.bot == "main"));

        // The `since` cutoff excludes the backdated row.
        let rollup = store
            .usage_rollup(&admin, Utc::now() - chrono::Duration::days(1), None, None)
            .unwrap();
        assert_eq!(rollup.totals.calls, 3);
        assert_eq!(rollup.per_day.len(), 1);
    }

    #[test]
    fn usage_rollup_empty_result_shape_and_row_caps() {
        let store = store();
        let admin = admin(&store);
        let rollup = store
            .usage_rollup(&admin, Utc::now() - chrono::Duration::days(7), None, None)
            .unwrap();
        assert_eq!(rollup.totals, UsageTotals::default());
        assert!(rollup.per_day.is_empty());
        assert!(rollup.per_bot.is_empty());
        // per_bot is capped at 100 rows even with more bots.
        for index in 0..120 {
            let task = store
                .enqueue_task(
                    &admin,
                    "turn",
                    &format!("bot-{index:03}"),
                    &serde_json::json!({}),
                    0,
                    utc_now(),
                )
                .unwrap();
            model_used(&store, &admin, Some(&task.id), 1, 1);
        }
        let rollup = store
            .usage_rollup(&admin, Utc::now() - chrono::Duration::days(90), None, None)
            .unwrap();
        assert_eq!(rollup.totals.calls, 120);
        assert_eq!(rollup.per_bot.len(), 100);
    }

    #[test]
    fn memory_and_bot_artifact_counts() {
        let store = store();
        let admin = admin(&store);
        assert_eq!(store.count_memories(&admin).unwrap(), 0);
        assert_eq!(store.count_bot_artifacts(&admin, "main").unwrap(), 0);
        crate::memory::add(&store, &admin, "fact", "synthetic fact", "test").unwrap();
        assert_eq!(store.count_memories(&admin).unwrap(), 1);

        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        store
            .ensure_conversation_accepts_turns(&admin, "owner")
            .unwrap();
        let turn = store
            .create_turn(&admin, &task.id, "main", "owner", &serde_json::json!({}))
            .unwrap();
        store
            .create_action(
                &admin,
                "deck_build",
                Some(&task.id),
                Some(&turn.id),
                "{}",
                "hash-a",
                None,
                Some("artifact-a"),
                "policy-synthetic",
            )
            .unwrap();
        store
            .create_action(
                &admin,
                "deck_build",
                Some(&task.id),
                Some(&turn.id),
                "{}",
                "hash-b",
                None,
                Some("artifact-a"),
                "policy-synthetic",
            )
            .unwrap();
        // Another bot's action must not count for main.
        let other_task = store
            .enqueue_task(
                &admin,
                "turn",
                "analyst",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        let other_turn = store
            .create_turn(
                &admin,
                &other_task.id,
                "analyst",
                "owner",
                &serde_json::json!({}),
            )
            .unwrap();
        store
            .create_action(
                &admin,
                "deck_build",
                Some(&other_task.id),
                Some(&other_turn.id),
                "{}",
                "hash-c",
                None,
                Some("artifact-c"),
                "policy-synthetic",
            )
            .unwrap();
        // Distinct hashes for main: artifact-a counted once.
        assert_eq!(store.count_bot_artifacts(&admin, "main").unwrap(), 1);
        assert_eq!(store.count_bot_artifacts(&admin, "analyst").unwrap(), 1);
        assert_eq!(store.count_bot_artifacts(&admin, "nobody").unwrap(), 0);
    }

    #[test]
    fn conversation_library_joins_actions_to_turns() {
        let store = store();
        let admin = admin(&store);
        store
            .ensure_conversation_accepts_turns(&admin, "dir:main")
            .unwrap();
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let turn = store
            .create_turn(&admin, &task.id, "main", "dir:main", &serde_json::json!({}))
            .unwrap();
        store
            .create_action(
                &admin,
                "deck_generate",
                Some(&task.id),
                Some(&turn.id),
                "{}",
                "hash-args",
                None,
                Some("abc123"),
                "v1",
            )
            .unwrap();
        store
            .create_action(
                &admin,
                "tavily_search",
                Some(&task.id),
                Some(&turn.id),
                "{}",
                "hash-search",
                None,
                None,
                "v1",
            )
            .unwrap();
        let action = store
            .create_action(
                &admin,
                "deck_render",
                Some(&task.id),
                Some(&turn.id),
                "{}",
                "hash-render",
                None,
                None,
                "v1",
            )
            .unwrap();
        store
            .update_action(
                &admin,
                &action.id,
                "executed",
                Some(&serde_json::json!({"artifact_hash": "def456"})),
            )
            .unwrap();
        let artifacts = store
            .list_conversation_artifacts(&admin, "dir:main")
            .unwrap();
        assert_eq!(artifacts.len(), 2);
        assert_eq!(artifacts[0].hash, "def456");
        assert_eq!(artifacts[0].tool, "deck_render");
        assert_eq!(artifacts[1].hash, "abc123");
        assert!(
            store
                .list_conversation_artifacts(&admin, "dir:other")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn conversation_library_includes_non_approval_artifacts() {
        let store = store();
        let admin = admin(&store);
        store
            .ensure_conversation_accepts_turns(&admin, "dir:main")
            .unwrap();
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let turn = store
            .create_turn(&admin, &task.id, "main", "dir:main", &serde_json::json!({}))
            .unwrap();
        store
            .record_conversation_artifact(
                &admin,
                "dir:main",
                Some(&turn.id),
                "docx_build",
                "hash-doc",
                "report.docx",
                None,
            )
            .unwrap();
        // A second write for the same hash updates the row instead of
        // duplicating it.
        store
            .record_conversation_artifact(
                &admin,
                "dir:main",
                Some(&turn.id),
                "docx_build",
                "hash-doc",
                "report.docx",
                None,
            )
            .unwrap();
        let artifacts = store
            .list_conversation_artifacts(&admin, "dir:main")
            .unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].hash, "hash-doc");
        assert_eq!(artifacts[0].tool, "docx_build");
        assert_eq!(store.count_bot_artifacts(&admin, "main").unwrap(), 1);
    }

    #[test]
    fn visible_history_keeps_specialist_names() {
        let store = store();
        let admin = admin(&store);
        store
            .append_message_named(
                &admin,
                "room:review",
                None,
                Role::Assistant,
                "from analyst",
                Some("analyst"),
            )
            .unwrap();
        store
            .append_message(&admin, "room:review", None, Role::Tool, "hidden tool")
            .unwrap();
        let messages = store
            .list_visible_messages(&admin, "room:review", 10)
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].name.as_deref(), Some("analyst"));
        assert_eq!(messages[0].content, "from analyst");
    }

    #[test]
    fn visible_history_attributes_assistant_messages_to_the_turn_bot() {
        let store = store();
        let admin = admin(&store);
        let task = store
            .enqueue_task(
                &admin,
                "turn",
                "analyst",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        let turn = store
            .create_turn(
                &admin,
                &task.id,
                "analyst",
                "dir:analyst",
                &serde_json::json!({}),
            )
            .unwrap();
        store
            .append_message(
                &admin,
                "dir:analyst",
                Some(&turn.id),
                Role::Assistant,
                "from analyst",
            )
            .unwrap();
        let messages = store
            .list_visible_messages(&admin, "dir:analyst", 10)
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].bot.as_deref(), Some("analyst"));
    }

    #[test]
    fn applies_migrations_and_vector_table() {
        let store = store();
        store.health().unwrap();
        let connection = store.connection().unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);
        connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='conversations'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='conversation_teams'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='device_tokens'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='users'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='invites'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO chunk_vectors(chunk_id, embedding) VALUES ('x', ?1)",
                params![
                    vec![0.0f32; 384]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect::<Vec<u8>>()
                ],
            )
            .unwrap();
    }

    #[test]
    fn upgrades_a_version_two_database_in_place() {
        let path = std::env::temp_dir().join(format!("serabot-store-v2-{}.db", new_id()));
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            connection.execute_batch(MIGRATION_1).unwrap();
            connection.execute_batch(MIGRATION_2).unwrap();
            connection.pragma_update(None, "user_version", 2).unwrap();
        }
        let store = Store::open(&path, 384, 5000).unwrap();
        store.health().unwrap();
        let version: i64 = store
            .connection()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);
        assert!(store.list_device_tokens().unwrap().is_empty());
        // The team table arrives with the same migration batch.
        assert!(
            store
                .get_conversation_team(&admin(&store), "room:review")
                .unwrap()
                .is_none()
        );
        // The identity batch arrived too: the bootstrap admin exists.
        let admin = store.admin_user().unwrap().unwrap();
        assert_eq!(admin.id, ADMIN_USER_ID);
        assert_eq!(admin.role, UserRole::Admin);
    }

    /// A database at `user_version = 25` keeps its memories through the
    /// memory v2 batch: rows become explicit, active, importance 0.5, get a
    /// content hash, and are searchable through the rebuilt FTS index.
    #[test]
    fn migrates_a_version_twenty_five_database_with_memory_v2() {
        let path = std::env::temp_dir().join(format!("serabot-store-v25-{}.db", new_id()));
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            let migrations: [(i64, &str); 15] = [
                (1, MIGRATION_1),
                (2, MIGRATION_2),
                (3, MIGRATION_3),
                (4, MIGRATION_4),
                (5, MIGRATION_5),
                (6, MIGRATION_6),
                (7, MIGRATION_7),
                (8, MIGRATION_8),
                (9, MIGRATION_9),
                (10, MIGRATION_10),
                (11, MIGRATION_11),
                (12, MIGRATION_12),
                (13, MIGRATION_13),
                (14, MIGRATION_14),
                (15, MIGRATION_15),
            ];
            for (version, sql) in migrations {
                connection.execute_batch(sql).unwrap();
                connection
                    .pragma_update(None, "user_version", version)
                    .unwrap();
            }
            for (version, sql) in [
                (17, MIGRATION_17),
                (18, MIGRATION_18),
                (19, MIGRATION_19),
                (21, MIGRATION_21),
                (25, MIGRATION_25),
            ] {
                connection.execute_batch(sql).unwrap();
                connection
                    .pragma_update(None, "user_version", version)
                    .unwrap();
            }
            connection
                .execute(
                    "INSERT INTO memories(id, kind, content, source, created_at, updated_at, user_id)
                     VALUES ('mem-legacy', 'fact', 'Keeps the harbour boat in Genoa',
                             'operator:test', '2026-01-01T00:00:00.000Z',
                             '2026-01-01T00:00:00.000Z', '00000000-0000-7000-8000-000000000001')",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(&path, 384, 5000).unwrap();
        let version: i64 = store
            .connection()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);
        let admin = admin(&store);
        let memory = crate::memory::get(&store, &admin, "mem-legacy").unwrap();
        assert_eq!(memory.origin, "explicit");
        assert_eq!(memory.status, "active");
        assert_eq!(memory.importance, 0.5);
        assert_eq!(memory.recall_count, 0);
        let hashed: i64 = store
            .connection()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE content_hash IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(hashed, 0, "existing rows get a content hash");
        let hits = crate::memory::search(
            &store,
            &admin,
            "harbour",
            &crate::memory::MemoryFilter::default(),
            5,
        )
        .unwrap();
        assert_eq!(hits.len(), 1, "the FTS index covers migrated rows");
        assert_eq!(hits[0].memory.id, "mem-legacy");
        // The summaries table arrives with the batch.
        assert!(
            crate::memory::latest_summary(&store, &admin, "dir:main")
                .unwrap()
                .is_none()
        );
    }

    /// A database at `user_version = 7` (the last single-operator schema)
    /// carries over: the admin user appears, `kv['admin_user_id']` is set,
    /// and pre-existing device tokens and conversations resolve to the admin.
    #[test]
    fn migrates_a_version_seven_database_with_admin_backfill() {
        let path = std::env::temp_dir().join(format!("serabot-store-v7-{}.db", new_id()));
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            let migrations = [
                MIGRATION_1,
                MIGRATION_2,
                MIGRATION_3,
                MIGRATION_4,
                MIGRATION_5,
                MIGRATION_6,
                MIGRATION_7,
            ];
            for (index, migration) in migrations.iter().enumerate() {
                connection.execute_batch(migration).unwrap();
                connection
                    .pragma_update(None, "user_version", index as i64 + 1)
                    .unwrap();
            }
            // Pre-migration operator state: a CLI device token, a
            // conversation, and the file-era bot row, with no user anywhere.
            connection
                .execute(
                    "INSERT INTO device_tokens(id, label, token_hash, created_at)
                     VALUES ('tok-legacy', 'desktop', 'legacy-hash', '2026-01-01T00:00:00.000Z')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO conversations(id, kind, created_at, updated_at)
                     VALUES ('dir:main', 'direct', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO bots(name, config_json, enabled, updated_at)
                     VALUES ('main', '{\"name\":\"main\"}', 1, '2026-01-01T00:00:00.000Z')",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(&path, 384, 5000).unwrap();
        let admin_id = admin(&store);
        let version: i64 = store
            .connection()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);

        let admin = store.admin_user().unwrap().unwrap();
        assert_eq!(admin.id, ADMIN_USER_ID);
        assert_eq!(admin.provider_subject, "local:admin");
        assert_eq!(admin.role, UserRole::Admin);
        assert_eq!(admin.status, UserStatus::Active);
        assert_eq!(admin.email, "");
        assert_eq!(admin.display_name, "Admin");
        // created_at is a real RFC3339 millisecond timestamp, not utc_now()
        // fallback drift.
        assert!(admin.created_at > Utc::now() - chrono::Duration::hours(1));
        assert_eq!(
            store.kv_get("admin_user_id").unwrap().as_deref(),
            Some(ADMIN_USER_ID)
        );

        // Existing data survives untouched and now belongs to the admin.
        let token = store.device_token_by_hash("legacy-hash").unwrap().unwrap();
        assert_eq!(token.id, "tok-legacy");
        assert_eq!(token.user_id.as_deref(), Some(ADMIN_USER_ID));
        let legacy = store.get_conversation(&admin_id, "dir:main").unwrap();
        assert!(legacy.is_some());

        // The admin can no longer be created again by sign-in: the subject is
        // taken, so an attacker cannot claim `local:admin` through OIDC.
        let attempt = store
            .complete_login(
                "local:admin",
                "attacker@example.example",
                "Attacker",
                None,
                10,
            )
            .unwrap();
        assert!(!attempt.created);
        assert_eq!(attempt.user.id, ADMIN_USER_ID);
        assert_eq!(attempt.user.role, UserRole::Admin, "role is never upserted");

        // The file-era bot row now belongs to the admin; its prompt is empty
        // until the startup fleet seeding repairs it from the template.
        let bots = store.list_bots(&admin_id).unwrap();
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].name, "main");
        assert!(bots[0].enabled);
        assert_eq!(bots[0].prompt, "");
        assert_eq!(bots[0].config["name"], "main");
        assert!(
            store
                .get_bot(&admin_id, "main")
                .unwrap()
                .is_some_and(|bot| bot.prompt.is_empty())
        );
        // The per-user skill table arrived with the same migration.
        let connection = store.connection().unwrap();
        let user_skills: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='user_skills'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(user_skills, 1);
    }

    /// A database at `user_version = 8` (phase 1, users exist but data rows
    /// are still unscoped) migrates to 9: every user-owned table carries
    /// `user_id` (NOT NULL, referencing a user) and every pre-existing row
    /// is backfilled to the admin.
    #[test]
    fn migrates_a_version_eight_database_with_user_scoping() {
        let path = std::env::temp_dir().join(format!("serabot-store-v8-{}.db", new_id()));
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            let migrations = [
                MIGRATION_1,
                MIGRATION_2,
                MIGRATION_3,
                MIGRATION_4,
                MIGRATION_5,
                MIGRATION_6,
                MIGRATION_7,
                MIGRATION_8,
            ];
            for (index, migration) in migrations.iter().enumerate() {
                connection.execute_batch(migration).unwrap();
                connection
                    .pragma_update(None, "user_version", index as i64 + 1)
                    .unwrap();
            }
            // Pre-migration single-operator state: one row in every table
            // that migration 0009 must scope.
            connection.execute_batch(
                "INSERT INTO conversations(id, kind, created_at, updated_at)
                 VALUES ('owner', 'legacy', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO tasks(id, kind, bot, payload_json, status, run_after, created_at, updated_at)
                 VALUES ('task-1', 'turn', 'main', '{}', 'done', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO turns(id, task_id, bot, conversation_id, status, state_json, created_at, updated_at)
                 VALUES ('turn-1', 'task-1', 'main', 'owner', 'completed', '{}', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO messages(id, conversation_id, turn_id, role, content, created_at)
                 VALUES ('msg-1', 'owner', 'turn-1', 'user', 'hello', '2026-01-01T00:00:00.000Z');
                 INSERT INTO actions(id, tool, task_id, turn_id, canonical_args, canonical_hash, policy_version, status, created_at, updated_at)
                 VALUES ('act-1', 'upload', 'task-1', 'turn-1', '{}', 'hash-1', 'v1', 'executed', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO approvals(id, action_id, tool, summary, state, expires_at, created_at)
                 VALUES ('apr-1', 'act-1', 'upload', 'upload', 'approved_once', '2026-01-02T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO standing_grants(id, tool, canonical_hash, policy_version, approval_id, created_at)
                 VALUES ('grt-1', 'upload', 'hash-1', 'v1', 'apr-1', '2026-01-01T00:00:00.000Z');
                 INSERT INTO memories(id, kind, content, source, created_at, updated_at)
                 VALUES ('mem-1', 'fact', 'synthetic fact', 'test', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO documents(id, source_path, sha256, title, mime, status, created_at, updated_at)
                 VALUES ('doc-1', '/tmp/a.txt', 'sha-1', 'A', 'text/plain', 'ready', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO routines(id, name, kind, enabled, next_run_at, config_json, created_at, updated_at)
                 VALUES ('rtn-1', 'morning_brief', 'daily', 1, '2026-01-01T00:00:00.000Z', '{}', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO outbox(id, kind, destination, payload_json, status, created_at, updated_at)
                 VALUES ('obx-1', 'telegram', 'owner', '{}', 'pending', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO events(at, kind, payload_json)
                 VALUES ('2026-01-01T00:00:00.000Z', 'message', '{}');
                 INSERT INTO opportunities(id, source, external_id, title, first_seen, last_seen)
                 VALUES ('opp-1', 'portal', 'ext-1', 'Tender', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
                 INSERT INTO deadlines(id, opportunity_id, due_date, precision, source_text, status, observed_at)
                 VALUES ('dl-1', 'opp-1', '2026-01-05', 'date', '5 January', 'upcoming', '2026-01-01T00:00:00.000Z');
                 INSERT INTO source_runs(id, source, started_at, ok, items_seen)
                 VALUES ('run-1', 'portal', '2026-01-01T00:00:00.000Z', 1, 1);",
            )
            .unwrap();
        }
        let store = Store::open(&path, 384, 5000).unwrap();
        let connection = store.connection().unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);

        // Every scoped table carries user_id = the admin, and the column is
        // NOT NULL with a real foreign key.
        for table in [
            "conversations",
            "tasks",
            "turns",
            "messages",
            "actions",
            "approvals",
            "standing_grants",
            "memories",
            "documents",
            "routines",
            "outbox",
            "events",
            "opportunities",
            "deadlines",
            "source_runs",
        ] {
            let (count, distinct): (i64, i64) = connection
                .query_row(
                    &format!(
                        "SELECT COUNT(*), COUNT(DISTINCT user_id) FROM {table} WHERE user_id IS NULL OR user_id <> ?1"
                    ),
                    params![ADMIN_USER_ID],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(count, 0, "{table} has rows not owned by the admin");
            assert_eq!(distinct, 0);
            // The migration rebuilt the table, so user_id is NOT NULL and
            // references users(id); an insert with an unknown owner must
            // fail the foreign-key check.
            let not_null: i64 = connection
                .query_row(
                    &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = 'user_id' AND \"notnull\" = 1"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(not_null, 1, "{table}.user_id must be NOT NULL");
            let violation: Option<i64> = connection
                .query_row(
                    &format!(
                        "SELECT 1 FROM pragma_foreign_key_list('{table}') WHERE \"table\" = 'users' AND \"from\" = 'user_id'"
                    ),
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(None);
            assert_eq!(
                violation,
                Some(1),
                "{table}.user_id must reference users(id)"
            );
        }
        // The rebuilt schema is referentially clean as a whole.
        let fk_errors: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(fk_errors, 0);
        // Indexes survived the rebuild and the new user indexes exist.
        for index in [
            "idx_tasks_claim",
            "idx_tasks_lease",
            "idx_tasks_user",
            "idx_turns_task",
            "idx_messages_conversation",
            "idx_actions_hash",
            "idx_actions_user",
            "idx_approvals_pending",
            "idx_grants_match",
            "idx_memories_user",
            "idx_outbox_status",
            "idx_events_user",
            "idx_deadlines_date",
            "idx_source_runs_source",
            "idx_conversations_parent",
            "idx_conversations_archived",
            "idx_conversations_user",
        ] {
            let found: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    params![index],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "index {index} must exist");
        }
        // And the events sequence did not reset: new events keep counting up.
        let before: i64 = connection
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        store
            .append_event(ADMIN_USER_ID, "test", &serde_json::json!({}))
            .unwrap();
        let after: i64 = connection
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(after > before, "events sequence must keep advancing");
    }

    /// A database at `user_version = 9` (phase 2, every user-owned table is
    /// scoped but `bots` is still keyed by name) migrates to 10: the bot rows
    /// land under the admin with an empty prompt, and `user_skills` exists
    /// with a per-user primary key.
    #[test]
    fn migrates_a_version_nine_database_to_per_user_fleets() {
        let path = std::env::temp_dir().join(format!("serabot-store-v9-{}.db", new_id()));
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            let migrations = [
                MIGRATION_1,
                MIGRATION_2,
                MIGRATION_3,
                MIGRATION_4,
                MIGRATION_5,
                MIGRATION_6,
                MIGRATION_7,
                MIGRATION_8,
                MIGRATION_9,
            ];
            for (index, migration) in migrations.iter().enumerate() {
                connection.execute_batch(migration).unwrap();
                connection
                    .pragma_update(None, "user_version", index as i64 + 1)
                    .unwrap();
            }
            connection
                .execute(
                    "INSERT INTO bots(name, config_json, enabled, updated_at)
                     VALUES ('main', '{\"name\":\"main\",\"role\":\"orchestrator\"}', 1,
                             '2026-01-01T00:00:00.000Z')",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(&path, 384, 5000).unwrap();
        let connection = store.connection().unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);

        // The old row is now the admin's, with the empty prompt the migration
        // header documents; startup seeding fills it from the template.
        let bot = store.get_bot(ADMIN_USER_ID, "main").unwrap().unwrap();
        assert_eq!(bot.name, "main");
        assert_eq!(bot.prompt, "");
        assert!(bot.enabled);
        assert_eq!(bot.config["role"], "orchestrator");

        // The bots primary key is (user_id, name): the same bot name can
        // exist for two users, but not twice for one user.
        let member = store
            .create_user("microsoft:fleet-member", "m@example.example", "M")
            .unwrap();
        store
            .upsert_bot(
                &member.id,
                "main",
                &serde_json::json!({"name": "main"}),
                "member prompt",
                true,
            )
            .unwrap();
        assert_eq!(store.count_bots(ADMIN_USER_ID).unwrap(), 1);
        assert_eq!(store.count_bots(&member.id).unwrap(), 1);
        let duplicate = connection.execute(
            "INSERT INTO bots(user_id, name, config_json, prompt, enabled, updated_at)
             VALUES (?1, 'main', '{}', '', 1, '2026-01-01T00:00:00.000Z')",
            params![ADMIN_USER_ID],
        );
        assert!(duplicate.is_err(), "bots PK must be (user_id, name)");

        // user_skills is per user: the same id can exist for both users.
        assert!(
            store
                .insert_user_skill(ADMIN_USER_ID, "notes", "Notes", "Admin notes", "# Notes\n")
                .unwrap()
        );
        assert!(
            store
                .insert_user_skill(&member.id, "notes", "Notes", "Member notes", "# Notes\n")
                .unwrap()
        );
        assert!(
            !store
                .insert_user_skill(ADMIN_USER_ID, "notes", "Notes", "Again", "# Notes\n")
                .unwrap()
        );
        assert_eq!(store.list_user_skills(ADMIN_USER_ID).unwrap().len(), 1);
        assert_eq!(store.list_user_skills(&member.id).unwrap().len(), 1);
        assert_eq!(
            store
                .get_user_skill(&member.id, "notes")
                .unwrap()
                .unwrap()
                .description,
            "Member notes"
        );
        assert!(
            store
                .get_user_skill(ADMIN_USER_ID, "missing")
                .unwrap()
                .is_none()
        );

        // Both new tables reference users(id) and are referentially clean.
        for table in ["bots", "user_skills"] {
            let fk: Option<i64> = connection
                .query_row(
                    &format!(
                        "SELECT 1 FROM pragma_foreign_key_list('{table}') WHERE \"table\" = 'users' AND \"from\" = 'user_id'"
                    ),
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(None);
            assert_eq!(fk, Some(1), "{table}.user_id must reference users(id)");
        }
        let fk_errors: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(fk_errors, 0);
        let index: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_bots_user'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    /// Bot rows are strictly per user: the same name is two independent rows,
    /// and every read/update/delete is filtered by the acting user.
    #[test]
    fn bots_are_scoped_per_user() {
        let store = store();
        let admin = admin(&store);
        let member = store
            .create_user("microsoft:bot-member", "b@example.example", "B")
            .unwrap();
        let admin_config = serde_json::json!({"name": "notes", "enabled": true});
        let member_config = serde_json::json!({"name": "notes", "enabled": false});
        assert!(
            store
                .insert_bot(&admin, "notes", &admin_config, "admin prompt", true)
                .unwrap()
        );
        assert!(
            store
                .insert_bot(&member.id, "notes", &member_config, "member prompt", false)
                .unwrap()
        );
        assert!(
            !store
                .insert_bot(&admin, "notes", &admin_config, "again", true)
                .unwrap()
        );

        let admin_bot = store.get_bot(&admin, "notes").unwrap().unwrap();
        assert_eq!(admin_bot.prompt, "admin prompt");
        assert!(admin_bot.enabled);
        let member_bot = store.get_bot(&member.id, "notes").unwrap().unwrap();
        assert_eq!(member_bot.prompt, "member prompt");
        assert!(!member_bot.enabled);

        // Cross-user writes and deletes miss; the owner's row is untouched.
        assert!(
            store
                .insert_bot(&admin, "admin-only", &admin_config, "admin only", true)
                .unwrap()
        );
        assert!(
            !store
                .update_bot(&member.id, "admin-only", &member_config, "hijacked", true)
                .unwrap()
        );
        assert_eq!(
            store.get_bot(&admin, "admin-only").unwrap().unwrap().prompt,
            "admin only"
        );
        assert!(!store.delete_bot(&member.id, "admin-only").unwrap());
        assert!(store.get_bot(&admin, "admin-only").unwrap().is_some());
        assert!(store.get_bot(&admin, "notes").unwrap().is_some());

        // The owner can update and delete their own row.
        assert!(
            store
                .update_bot(&admin, "notes", &admin_config, "new prompt", false)
                .unwrap()
        );
        assert_eq!(
            store.get_bot(&admin, "notes").unwrap().unwrap().prompt,
            "new prompt"
        );
        assert!(store.delete_bot(&admin, "notes").unwrap());
        assert!(store.get_bot(&admin, "notes").unwrap().is_none());
        assert!(store.get_bot(&member.id, "notes").unwrap().is_some());
    }

    /// User-created skills are strictly per user: the same id can exist for
    /// two users, and one user's row is invisible to the other.
    #[test]
    fn user_skills_are_scoped_per_user() {
        let store = store();
        let admin = admin(&store);
        let member = store
            .create_user("microsoft:skill-member", "s@example.example", "S")
            .unwrap();
        assert!(
            store
                .insert_user_skill(&admin, "notes", "Notes", "Admin notes", "# Admin\n")
                .unwrap()
        );
        assert!(
            store
                .insert_user_skill(&member.id, "notes", "Notes", "Member notes", "# Member\n")
                .unwrap()
        );
        assert!(
            !store
                .insert_user_skill(&admin, "notes", "Notes", "Again", "# Again\n")
                .unwrap()
        );
        assert_eq!(
            store
                .get_user_skill(&admin, "notes")
                .unwrap()
                .unwrap()
                .description,
            "Admin notes"
        );
        assert_eq!(
            store
                .get_user_skill(&member.id, "notes")
                .unwrap()
                .unwrap()
                .description,
            "Member notes"
        );
        assert!(
            store
                .get_user_skill(&member.id, "missing")
                .unwrap()
                .is_none()
        );
        assert!(store.delete_user_skill(&member.id, "notes").unwrap());
        assert!(store.get_user_skill(&admin, "notes").unwrap().is_some());
        assert!(!store.delete_user_skill(&member.id, "notes").unwrap());
    }

    #[test]
    fn users_round_trip_and_admin_is_unique() {
        let store = store();
        let admin = store.admin_user().unwrap().unwrap();
        assert_eq!(admin.role, UserRole::Admin);
        assert_eq!(store.user_count().unwrap(), 1);

        let created = store
            .create_user("microsoft:abc123", "member@example.example", "Member One")
            .unwrap();
        assert_eq!(created.role, UserRole::Member);
        assert_eq!(created.status, UserStatus::Active);
        assert_ne!(created.id, admin.id);

        assert_eq!(
            store
                .get_user_by_subject("microsoft:abc123")
                .unwrap()
                .unwrap()
                .id,
            created.id
        );
        assert!(store.get_user("missing-user").unwrap().is_none());
        assert!(
            store
                .get_user_by_subject("microsoft:nobody")
                .unwrap()
                .is_none()
        );

        let listed = store.list_users().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(
            listed[0].id, admin.id,
            "oldest first: admin bootstrapped first"
        );

        // Duplicate subjects are rejected by the UNIQUE constraint.
        assert!(
            store
                .create_user("microsoft:abc123", "clone@example.example", "Clone")
                .is_err()
        );

        // Oversized identity fields fail closed.
        assert!(
            store
                .create_user(
                    &format!("microsoft:{}", "x".repeat(400)),
                    "big@example.example",
                    "Big"
                )
                .is_err()
        );
        assert!(
            store
                .create_user("microsoft:ok", &"e".repeat(400), "Email Too Long")
                .is_err()
        );
    }

    #[test]
    fn disabled_users_cannot_authenticate_and_can_be_reenabled() {
        let store = store();
        let user = store
            .create_user("microsoft:disable-me", "off@example.example", "Off")
            .unwrap();
        let token = store
            .mint_session(&user.id, chrono::Duration::hours(1))
            .unwrap();
        let hash = sha256_hex(&token);
        assert!(store.session_user(&hash).unwrap().is_some());

        assert!(
            store
                .set_user_status(&user.id, UserStatus::Disabled)
                .unwrap()
        );
        assert_eq!(
            store.get_user(&user.id).unwrap().unwrap().status,
            UserStatus::Disabled
        );
        // The minted session immediately stops authorizing.
        assert!(store.session_user(&hash).unwrap().is_none());
        // And no new session can be minted while disabled.
        assert!(
            store
                .mint_session(&user.id, chrono::Duration::hours(1))
                .is_err()
        );
        // `complete_login` still resolves the disabled account (so the OIDC
        // callback audits the attempt); session issuance — the assertion
        // above — is the gate that fails closed.
        assert!(
            store
                .complete_login(
                    "microsoft:disable-me",
                    "off@example.example",
                    "Off",
                    None,
                    10,
                )
                .is_ok()
        );

        assert!(store.set_user_status(&user.id, UserStatus::Active).unwrap());
        assert!(store.session_user(&hash).unwrap().is_some());
        assert!(
            !store
                .set_user_status("missing-user", UserStatus::Active)
                .unwrap()
        );
    }

    #[test]
    fn invites_enforce_ttl_uses_and_transactional_consumption() {
        let store = store();
        let admin_id = store.admin_user_id().unwrap();

        let code = "invite-code-with-entropy-0123456789";
        store
            .mint_invite(code, 2, utc_now() + chrono::Duration::hours(48), &admin_id)
            .unwrap();
        let hash = sha256_hex(code);
        assert!(store.invite_is_redeemable(&hash).unwrap());
        assert!(
            !store
                .invite_is_redeemable(&sha256_hex("unknown-code"))
                .unwrap()
        );

        store.consume_invite(&hash).unwrap();
        assert!(store.invite_is_redeemable(&hash).unwrap(), "one use left");
        store.consume_invite(&hash).unwrap();
        assert!(
            !store.invite_is_redeemable(&hash).unwrap(),
            "uses exhausted"
        );
        assert!(store.consume_invite(&hash).is_err());

        // Expired invites are not redeemable and fail consumption.
        let expired = "expired-invite-code-0123456789abcdef";
        store
            .mint_invite(
                expired,
                5,
                utc_now() - chrono::Duration::seconds(1),
                &admin_id,
            )
            .unwrap();
        let expired_hash = sha256_hex(expired);
        assert!(!store.invite_is_redeemable(&expired_hash).unwrap());
        assert!(store.consume_invite(&expired_hash).is_err());

        // Bounds: zero uses and absurd codes are rejected.
        assert!(
            store
                .mint_invite(
                    "zero-uses",
                    0,
                    utc_now() + chrono::Duration::hours(1),
                    &admin_id
                )
                .is_err()
        );
        assert!(
            store
                .mint_invite("", 1, utc_now() + chrono::Duration::hours(1), &admin_id)
                .is_err()
        );
        assert!(
            store
                .mint_invite(
                    &"x".repeat(300),
                    1,
                    utc_now() + chrono::Duration::hours(1),
                    &admin_id
                )
                .is_err()
        );
    }

    #[test]
    fn complete_login_creates_with_invite_and_reuses_existing_subject() {
        let store = store();
        let admin_id = store.admin_user_id().unwrap();
        let code = "first-login-invite-0123456789abcdef";
        store
            .mint_invite(code, 1, utc_now() + chrono::Duration::hours(48), &admin_id)
            .unwrap();
        let invite_hash = sha256_hex(code);

        // No invite: creating a new subject fails closed.
        assert!(
            store
                .complete_login("microsoft:new-user", "new@example.example", "New", None, 10)
                .is_err()
        );

        // With the invite: the user is created and the invite is consumed.
        let outcome = store
            .complete_login(
                "microsoft:new-user",
                "new@example.example",
                "New",
                Some(&invite_hash),
                10,
            )
            .unwrap();
        assert!(outcome.created);
        assert_eq!(outcome.user.role, UserRole::Member);
        assert!(!store.invite_is_redeemable(&invite_hash).unwrap());

        // The same subject signing in again needs no new invite and refreshes
        // the profile fields.
        let again = store
            .complete_login(
                "microsoft:new-user",
                "renamed@example.example",
                "Renamed",
                None,
                10,
            )
            .unwrap();
        assert!(!again.created);
        assert_eq!(again.user.id, outcome.user.id);
        assert_eq!(again.user.email, "renamed@example.example");
        assert_eq!(again.user.display_name, "Renamed");

        // Exhausted invite cannot create a second account.
        let other = store
            .complete_login(
                "microsoft:second-user",
                "second@example.example",
                "Second",
                Some(&invite_hash),
                10,
            )
            .unwrap_err();
        assert!(other.to_string().contains("invitation"));

        // The user cap is enforced, invite or not.
        let cap_code = "cap-invite-0123456789abcdef";
        store
            .mint_invite(
                cap_code,
                10,
                utc_now() + chrono::Duration::hours(48),
                &admin_id,
            )
            .unwrap();
        let error = store
            .complete_login(
                "microsoft:third-user",
                "third@example.example",
                "Third",
                Some(&sha256_hex(cap_code)),
                2, // admin + new-user already exist
            )
            .unwrap_err();
        assert!(error.to_string().contains("limit"));
    }

    #[test]
    fn sessions_store_hashes_only_and_revoke_expires() {
        let store = store();
        let user = store
            .create_user("microsoft:session-user", "s@example.example", "S")
            .unwrap();

        let token = store
            .mint_session(&user.id, chrono::Duration::hours(2))
            .unwrap();
        assert_eq!(token.len(), Store::SESSION_TOKEN_BYTES * 2);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // The stored hash is not the token, and the token appears nowhere.
        let hash = sha256_hex(&token);
        let record = store.device_token_by_hash(&hash).unwrap().unwrap();
        assert_eq!(record.user_id.as_deref(), Some(user.id.as_str()));
        assert_eq!(record.label, Store::SESSION_LABEL);
        assert!(record.expires_at.is_some());
        assert!(record.active_at(utc_now()));

        let resolved = store.session_user(&hash).unwrap().unwrap();
        assert_eq!(resolved.id, user.id);

        // Unknown users and bogus ttls fail closed.
        assert!(
            store
                .mint_session("missing-user", chrono::Duration::hours(1))
                .is_err()
        );
        assert!(
            store
                .mint_session(&user.id, chrono::Duration::zero())
                .is_err()
        );
        assert!(
            store
                .mint_session(&user.id, Store::MAX_SESSION_TTL * 2)
                .is_err()
        );

        // Revocation kills the session and is idempotent.
        assert!(store.revoke_session(&hash).unwrap());
        assert!(store.session_user(&hash).unwrap().is_none());
        assert!(
            store.revoke_session(&hash).unwrap(),
            "revoking twice stays true"
        );
        assert!(!store.revoke_session(&sha256_hex("never-minted")).unwrap());

        // Expiry: a session with a past TTL never resolves.
        let expired_token = store
            .mint_session(&user.id, chrono::Duration::hours(1))
            .unwrap();
        let expired_hash = sha256_hex(&expired_token);
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE device_tokens SET expires_at = ?1 WHERE token_hash = ?2",
                params![
                    to_string(utc_now() - chrono::Duration::seconds(1)),
                    expired_hash
                ],
            )
            .unwrap();
        assert!(store.session_user(&expired_hash).unwrap().is_none());
    }

    #[test]
    fn device_tokens_round_trip_without_storing_plaintext() {
        let store = store();
        let expires = utc_now() + chrono::Duration::days(30);
        store
            .insert_device_token("tok-1", "desktop-win", "hash-only", None, Some(expires))
            .unwrap();
        let found = store.device_token_by_hash("hash-only").unwrap().unwrap();
        assert_eq!(found.id, "tok-1");
        assert_eq!(found.label, "desktop-win");
        assert!(found.expires_at.is_some());
        assert!(found.last_used_at.is_none());
        assert!(found.active_at(utc_now()));
        assert!(store.device_token_by_hash("absent").unwrap().is_none());

        store.touch_device_token("tok-1", utc_now()).unwrap();
        assert!(
            store.list_device_tokens().unwrap()[0]
                .last_used_at
                .is_some()
        );

        assert!(store.revoke_device_token("tok-1").unwrap());
        let revoked = store.device_token_by_hash("hash-only").unwrap().unwrap();
        assert!(revoked.revoked_at.is_some());
        assert!(!revoked.active_at(utc_now()));
        assert!(!store.revoke_device_token("absent").unwrap());
    }

    #[test]
    fn expired_tokens_are_inactive() {
        let store = store();
        store
            .insert_device_token(
                "tok-2",
                "old-laptop",
                "expired-hash",
                None,
                Some(utc_now() - chrono::Duration::seconds(1)),
            )
            .unwrap();
        let token = store.device_token_by_hash("expired-hash").unwrap().unwrap();
        assert!(!token.active_at(utc_now()));
    }

    #[test]
    fn conversations_keep_metadata_and_paginate() {
        let store = store();
        let admin = admin(&store);
        store
            .create_conversation(&admin, "sec:finance", "section", None)
            .unwrap();
        store
            .create_conversation(&admin, "grp:ops", "group", Some("sec:finance"))
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE conversations SET updated_at = '2026-01-01T00:00:00.000Z'",
                [],
            )
            .unwrap();
        store
            .append_message(&admin, "grp:ops", None, Role::User, "hello")
            .unwrap();

        let all = store.list_conversations(&admin, 10, None, false).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "grp:ops", "message activity sorts first");
        assert!(all[0].last_message_at.is_some());
        assert!(all[1].title.is_none());

        assert!(
            store
                .rename_conversation(&admin, "grp:ops", "Operations")
                .unwrap()
        );
        assert!(!store.rename_conversation(&admin, "missing", "x").unwrap());
        let renamed = store.get_conversation(&admin, "grp:ops").unwrap().unwrap();
        assert_eq!(renamed.title.as_deref(), Some("Operations"));

        let page = store.list_conversations(&admin, 1, None, false).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].id, "grp:ops");
        let rest = store
            .list_conversations(&admin, 10, Some((page[0].updated_at, &page[0].id)), false)
            .unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "sec:finance");

        assert!(store.archive_conversation(&admin, "grp:ops").unwrap());
        let visible = store.list_conversations(&admin, 10, None, false).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "sec:finance");
        let with_archived = store.list_conversations(&admin, 10, None, true).unwrap();
        assert_eq!(with_archived.len(), 2);
        let archived = store.get_conversation(&admin, "grp:ops").unwrap().unwrap();
        assert!(archived.archived_at.is_some());
        assert_eq!(
            store
                .list_visible_messages(&admin, "grp:ops", 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn claims_competing_tasks_once() {
        let store = store();
        let admin = admin(&store);
        store
            .enqueue_task(
                &admin,
                "turn",
                "main",
                &serde_json::json!({"x": 1}),
                0,
                utc_now(),
            )
            .unwrap();
        let first = store.claim_task("a", 30).unwrap();
        let second = store.claim_task("b", 30).unwrap();
        assert!(first.is_some());
        assert!(second.is_none());
    }

    #[test]
    fn fencing_prevents_stale_completion() {
        let store = store();
        let admin = admin(&store);
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 30).unwrap().unwrap();
        assert_eq!(claimed.user_id, admin);
        assert!(
            !store
                .complete_task(&admin, &task.id, claimed.fencing_token + 1)
                .unwrap()
        );
        assert!(
            store
                .complete_task(&admin, &task.id, claimed.fencing_token)
                .unwrap()
        );
    }

    /// The daily quota counts only the acting user's tasks for the current
    /// UTC day. The (limit + 1)th enqueue fails with an explicit validation
    /// error and writes nothing; another user still has their own budget.
    #[test]
    fn task_quota_is_per_user_and_per_utc_day() {
        let store = store();
        let admin = admin(&store);
        let member = store
            .create_user("microsoft:quota-member", "q@example.example", "Q")
            .unwrap();
        for _ in 0..2 {
            store
                .enqueue_task_with_quota(
                    &admin,
                    "turn",
                    "main",
                    &serde_json::json!({}),
                    0,
                    utc_now(),
                    2,
                )
                .unwrap();
        }
        let error = store
            .enqueue_task_with_quota(
                &admin,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
                2,
            )
            .unwrap_err();
        assert!(
            matches!(&error, SeraError::Validation(message) if message.contains("2 tasks per user per UTC day")),
            "unexpected error: {error}"
        );
        assert_eq!(store.pending_task_count(&admin).unwrap(), 2);
        // The member's budget is untouched by the admin's usage.
        store
            .enqueue_task_with_quota(
                &member.id,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
                2,
            )
            .unwrap();
        assert_eq!(store.pending_task_count(&member.id).unwrap(), 1);

        // Backdating the admin's rows past the UTC day boundary frees the
        // budget: the window is the calendar day, not a rolling counter.
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE tasks SET created_at = ?1 WHERE user_id = ?2",
                params![to_string(utc_now() - chrono::Duration::days(1)), admin],
            )
            .unwrap();
        store
            .enqueue_task_with_quota(
                &admin,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
                2,
            )
            .unwrap();
    }

    #[test]
    fn duplicate_telegram_updates_are_ignored() {
        let store = store();
        assert!(store.record_telegram_update(42).unwrap());
        assert!(!store.record_telegram_update(42).unwrap());
    }

    #[test]
    fn approval_is_single_use_and_expires() {
        let store = store();
        let admin = admin(&store);
        let action = store
            .create_action(
                &admin,
                "onedrive_upload",
                None,
                None,
                "{}",
                "hash",
                Some("folder"),
                None,
                "p1",
            )
            .unwrap();
        let approval = store
            .create_approval(
                &admin,
                &action.id,
                "onedrive_upload",
                "upload",
                utc_now() + chrono::Duration::hours(1),
            )
            .unwrap();
        assert!(
            store
                .transition_approval(&admin, &approval.id, "approved_once", None, None)
                .unwrap()
        );
        assert!(
            !store
                .transition_approval(&admin, &approval.id, "denied", None, None)
                .unwrap()
        );
    }

    #[test]
    fn expired_approvals_cancel_suspended_tasks() {
        let store = store();
        let admin = admin(&store);
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 30).unwrap().unwrap();
        store
            .await_approval_task(&admin, &task.id, claimed.fencing_token)
            .unwrap();
        let action = store
            .create_action(
                &admin,
                "upload",
                Some(&task.id),
                None,
                "{}",
                "hash",
                Some("folder"),
                None,
                "p1",
            )
            .unwrap();
        let approval = store
            .create_approval(
                &admin,
                &action.id,
                "upload",
                "upload",
                utc_now() - chrono::Duration::minutes(1),
            )
            .unwrap();
        assert_eq!(store.expire_approvals().unwrap().len(), 1);
        assert_eq!(
            store.get_approval(&admin, &approval.id).unwrap().state,
            "expired"
        );
        assert_eq!(
            store.get_action(&admin, &action.id).unwrap().status,
            "expired"
        );
        assert_eq!(store.get_task(&admin, &task.id).unwrap().status, "failed");
    }

    #[test]
    fn backup_refuses_to_overwrite() {
        let store = store();
        let destination = std::env::temp_dir().join(format!("serabot-backup-test-{}.db", new_id()));
        store.backup_to(&destination).unwrap();
        assert!(destination.exists());
        assert!(store.backup_to(&destination).is_err());
        let _ = std::fs::remove_file(destination);
    }

    #[test]
    fn uncertain_expired_tasks_are_not_replayed() {
        let store = store();
        let admin = admin(&store);
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 1).unwrap().unwrap();
        let connection = store.connection().unwrap();
        connection
            .execute(
                "UPDATE tasks SET lease_until=?1, uncertain=1 WHERE id=?2",
                params![to_string(utc_now() - chrono::Duration::seconds(5)), task.id],
            )
            .unwrap();
        drop(connection);
        store.recover_expired_tasks().unwrap();
        let recovered = store.get_task(&admin, &task.id).unwrap();
        assert_eq!(recovered.status, "needs_review");
        assert_eq!(recovered.fencing_token, claimed.fencing_token);
        assert!(store.claim_task("worker", 1).unwrap().is_none());
    }

    #[test]
    fn marking_a_task_uncertain_is_scoped_to_its_owner_and_running_state() {
        let store = store();
        let admin = admin(&store);
        let other = store
            .create_user(
                "microsoft:uncertain-other",
                "other@example.example",
                "Other",
            )
            .unwrap()
            .id;
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        // Queued, not running: nothing to flag.
        assert!(!store.mark_task_uncertain(&admin, &task.id).unwrap());
        store.claim_task("worker", 60).unwrap().unwrap();
        // Another user cannot flag it.
        assert!(!store.mark_task_uncertain(&other, &task.id).unwrap());
        assert!(!store.get_task(&admin, &task.id).unwrap().uncertain);
        assert!(store.mark_task_uncertain(&admin, &task.id).unwrap());
        assert!(store.get_task(&admin, &task.id).unwrap().uncertain);
        assert!(!store.clear_task_uncertain(&other, &task.id).unwrap());
        assert!(store.get_task(&admin, &task.id).unwrap().uncertain);
        assert!(store.clear_task_uncertain(&admin, &task.id).unwrap());
    }

    #[test]
    fn an_uncertain_failure_goes_to_review_and_a_plain_one_retries() {
        let store = store();
        let admin = admin(&store);
        let flagged = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 60).unwrap().unwrap();
        assert!(store.mark_task_uncertain(&admin, &flagged.id).unwrap());
        assert!(
            store
                .fail_task(&admin, &flagged.id, claimed.fencing_token, "lost", 5)
                .unwrap()
        );
        assert_eq!(
            store.get_task(&admin, &flagged.id).unwrap().status,
            "needs_review"
        );

        let plain = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 60).unwrap().unwrap();
        assert!(
            store
                .fail_task(&admin, &plain.id, claimed.fencing_token, "flaky", 5)
                .unwrap()
        );
        assert_eq!(store.get_task(&admin, &plain.id).unwrap().status, "queued");
    }

    #[test]
    fn an_uncertain_final_failure_goes_to_review_and_a_plain_one_fails() {
        // `fail_task_final` (no more retries) round-trips the same status:
        // an uncertain effect is never replayed, it waits for the owner.
        let store = store();
        let admin = admin(&store);
        let flagged = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 60).unwrap().unwrap();
        assert!(store.mark_task_uncertain(&admin, &flagged.id).unwrap());
        assert!(
            store
                .fail_task_final(&admin, &flagged.id, claimed.fencing_token, "lost")
                .unwrap()
        );
        assert_eq!(
            store.get_task(&admin, &flagged.id).unwrap().status,
            "needs_review"
        );

        let plain = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 60).unwrap().unwrap();
        assert!(
            store
                .fail_task_final(&admin, &plain.id, claimed.fencing_token, "flaky")
                .unwrap()
        );
        assert_eq!(store.get_task(&admin, &plain.id).unwrap().status, "failed");
    }

    #[test]
    fn a_parked_task_waits_for_its_time_and_keeps_its_attempts() {
        let store = store();
        let admin = admin(&store);
        let task = store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 60).unwrap().unwrap();
        assert_eq!(claimed.attempts, 1);
        let until = utc_now() + chrono::Duration::seconds(60);
        assert!(
            store
                .park_task_waiting_model(&admin, &task.id, claimed.fencing_token, until)
                .unwrap()
        );
        let parked = store.get_task(&admin, &task.id).unwrap();
        assert_eq!(parked.status, "waiting_model");
        assert_eq!(parked.attempts, 0);
        assert!(parked.lease_until.is_none());
        assert!(store.claim_task("worker", 60).unwrap().is_none());
        assert_eq!(store.pending_task_count(&admin).unwrap(), 1);
        // Due: claimed again like a queued task.
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE tasks SET run_after=?1 WHERE id=?2",
                params![to_string(utc_now() - chrono::Duration::seconds(1)), task.id],
            )
            .unwrap();
        let again = store.claim_task("worker", 60).unwrap().unwrap();
        assert_eq!(again.id, task.id);
        // A stale token cannot park it.
        assert!(
            !store
                .park_task_waiting_model(&admin, &task.id, claimed.fencing_token, until)
                .unwrap()
        );
    }

    #[test]
    fn lease_renewal_keeps_a_running_task_from_recovery() {
        let store = store();
        let admin = admin(&store);
        store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 1).unwrap().unwrap();
        let expired = utc_now() - chrono::Duration::seconds(5);
        let connection = store.connection().unwrap();
        connection
            .execute(
                "UPDATE tasks SET lease_until=?1 WHERE id=?2",
                params![to_string(expired), claimed.id],
            )
            .unwrap();
        drop(connection);

        // A stale token renews nothing.
        assert!(
            !store
                .renew_task_lease(
                    &admin,
                    &claimed.id,
                    claimed.fencing_token + 1,
                    utc_now() + chrono::Duration::seconds(300),
                )
                .unwrap()
        );
        // The current token renews, and recovery then leaves the task alone.
        assert!(
            store
                .renew_task_lease(
                    &admin,
                    &claimed.id,
                    claimed.fencing_token,
                    utc_now() + chrono::Duration::seconds(300),
                )
                .unwrap()
        );
        assert_eq!(store.recover_expired_tasks().unwrap(), 0);
        let running = store.get_task(&admin, &claimed.id).unwrap();
        assert_eq!(running.status, "running");
        assert!(running.lease_until.unwrap() > utc_now());

        // Another user's id cannot renew the task.
        assert!(
            !store
                .renew_task_lease(
                    "00000000-0000-7000-8000-0000000000ff",
                    &claimed.id,
                    claimed.fencing_token,
                    utc_now() + chrono::Duration::seconds(300),
                )
                .unwrap()
        );
    }

    #[test]
    fn expired_lease_without_renewal_is_requeued() {
        let store = store();
        let admin = admin(&store);
        store
            .enqueue_task(&admin, "turn", "main", &serde_json::json!({}), 0, utc_now())
            .unwrap();
        let claimed = store.claim_task("worker", 1).unwrap().unwrap();
        let connection = store.connection().unwrap();
        connection
            .execute(
                "UPDATE tasks SET lease_until=?1 WHERE id=?2",
                params![
                    to_string(utc_now() - chrono::Duration::seconds(5)),
                    claimed.id
                ],
            )
            .unwrap();
        drop(connection);
        assert_eq!(store.recover_expired_tasks().unwrap(), 1);
        assert_eq!(
            store.get_task(&admin, &claimed.id).unwrap().status,
            "queued"
        );
    }

    #[test]
    fn conversation_metadata_rejects_container_turns() {
        let store = store();
        let admin = admin(&store);
        store
            .create_conversation(&admin, "sec:finance", "section", None)
            .unwrap();
        assert!(
            store
                .ensure_conversation_accepts_turns(&admin, "sec:finance")
                .is_err()
        );
        assert!(
            store
                .ensure_conversation_accepts_turns(&admin, "grp:ops")
                .is_err()
        );
        assert!(store.get_conversation(&admin, "grp:ops").unwrap().is_none());
        store
            .ensure_conversation_accepts_turns(&admin, "owner")
            .unwrap();
        store
            .ensure_conversation_accepts_turns(&admin, "dir:main")
            .unwrap();
        assert_eq!(
            store
                .get_conversation(&admin, "owner")
                .unwrap()
                .unwrap()
                .kind,
            "legacy"
        );
        assert_eq!(
            store
                .get_conversation(&admin, "dir:main")
                .unwrap()
                .unwrap()
                .kind,
            "direct"
        );
        store
            .ensure_conversation_accepts_turns(&admin, "owner")
            .unwrap();
    }

    #[test]
    fn conversation_tree_links_parents_and_rejects_bad_edges() {
        let store = store();
        let admin = admin(&store);
        store
            .create_conversation(&admin, "sec:finance", "section", None)
            .unwrap();
        store
            .create_conversation(&admin, "grp:ops", "group", Some("sec:finance"))
            .unwrap();
        store
            .create_conversation(&admin, "dir:analyst", "direct", Some("grp:ops"))
            .unwrap();
        store
            .create_conversation(&admin, "room:review", "room", Some("sec:finance"))
            .unwrap();
        assert_eq!(
            store
                .get_conversation(&admin, "dir:analyst")
                .unwrap()
                .unwrap()
                .parent_id
                .as_deref(),
            Some("grp:ops")
        );
        assert!(
            store
                .ensure_conversation_accepts_turns(&admin, "sec:finance")
                .is_err()
        );
        assert!(
            store
                .ensure_conversation_accepts_turns(&admin, "grp:ops")
                .is_err()
        );
        store
            .ensure_conversation_accepts_turns(&admin, "dir:analyst")
            .unwrap();
        store
            .ensure_conversation_accepts_turns(&admin, "room:review")
            .unwrap();
        assert!(
            store
                .create_conversation(&admin, "grp:other", "group", None)
                .is_err()
        );
        assert!(
            store
                .create_conversation(&admin, "sec:nested", "section", Some("sec:finance"))
                .is_err()
        );
        assert!(
            store
                .create_conversation(&admin, "dir:bad", "direct", Some("dir:analyst"))
                .is_err()
        );
        assert!(
            store
                .create_conversation(&admin, "sec:finance", "section", None)
                .unwrap_err()
                .to_string()
                .contains("already exists")
        );
    }

    // ---- Isolation suite (phase 2: cross-user access is impossible) ----

    /// User B never sees user A's conversations, messages, memories,
    /// documents, approvals, tasks or events: every scoped read returns
    /// empty for the rows of another user.
    #[test]
    fn isolation_cross_user_reads_return_nothing() {
        let store = store();
        let admin_id = admin(&store);
        let member = member(&store);

        // Admin owns a conversation with messages.
        store
            .ensure_conversation_accepts_turns(&admin_id, "dir:main")
            .unwrap();
        store
            .append_message(&admin_id, "dir:main", None, Role::User, "admin secret")
            .unwrap();
        let task = store
            .enqueue_task(
                &admin_id,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        let turn = store
            .create_turn(
                &admin_id,
                &task.id,
                "main",
                "dir:main",
                &serde_json::json!({}),
            )
            .unwrap();
        let action = store
            .create_action(
                &admin_id,
                "upload",
                Some(&task.id),
                Some(&turn.id),
                "{}",
                "hash-x",
                Some("folder"),
                None,
                "p1",
            )
            .unwrap();
        let _approval = store
            .create_approval(
                &admin_id,
                &action.id,
                "upload",
                "admin upload",
                utc_now() + chrono::Duration::hours(1),
            )
            .unwrap();
        crate::memory::add(&store, &admin_id, "fact", "admin private fact", "test").unwrap();
        store
            .append_event(
                &admin_id,
                "message",
                &serde_json::json!({"text": "admin event"}),
            )
            .unwrap();

        // The member sees none of it.
        assert!(
            store
                .list_conversations(&member.id, 100, None, true)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .get_conversation(&member.id, "dir:main")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .list_messages(&member.id, "dir:main", 100)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .list_visible_messages(&member.id, "dir:main", 100)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .history_for_llm(&member.id, "dir:main", 100, 60_000)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .get_conversation_team(&member.id, "dir:main")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .list_conversation_artifacts(&member.id, "dir:main")
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .list_pending_approvals(&member.id, 100)
                .unwrap()
                .is_empty()
        );
        assert!(store.get_task(&member.id, &task.id).is_err());
        assert_eq!(store.count_memories(&member.id).unwrap(), 0);
        assert!(store.events_after(&member.id, 0, 100).unwrap().is_empty());
        assert_eq!(store.pending_task_count(&member.id).unwrap(), 0);
        // The member's audit view holds only their own rows; the admin's
        // event/audit rows are not theirs.
        assert!(
            store
                .list_audit_for_user(&member.id, 100)
                .unwrap()
                .iter()
                .all(|entry| entry.actor == member.id)
        );
    }

    /// Cross-user writes fail closed: another user's conversation id cannot
    /// receive messages or turns, lazy creation refuses a taken id, and
    /// renames/archives on foreign rows report "not found".
    #[test]
    fn isolation_cross_user_writes_fail_closed() {
        let store = store();
        let admin_id = admin(&store);
        let member = member(&store);

        store
            .ensure_conversation_accepts_turns(&admin_id, "dir:main")
            .unwrap();

        // The member cannot append to the admin's conversation.
        assert!(
            store
                .append_message(&member.id, "dir:main", None, Role::User, "intrusion")
                .is_err()
        );
        // The member cannot create a turn under the admin's task.
        let admin_task = store
            .enqueue_task(
                &admin_id,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        assert!(
            store
                .create_turn(
                    &member.id,
                    &admin_task.id,
                    "main",
                    "dir:main",
                    &serde_json::json!({})
                )
                .is_err()
        );
        // The member's own task cannot create a turn in the admin's
        // conversation either.
        let member_task = store
            .enqueue_task(
                &member.id,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        assert!(
            store
                .create_turn(
                    &member.id,
                    &member_task.id,
                    "main",
                    "dir:main",
                    &serde_json::json!({})
                )
                .is_err()
        );
        // Lazy creation refuses an id another user already owns.
        assert!(
            store
                .ensure_conversation_accepts_turns(&member.id, "dir:main")
                .is_err()
        );
        // Foreign conversation mutations report the same as missing ids.
        assert!(
            !store
                .rename_conversation(&member.id, "dir:main", "Mine")
                .unwrap()
        );
        assert!(!store.archive_conversation(&member.id, "dir:main").unwrap());
        assert!(
            !store
                .unarchive_conversation(&member.id, "dir:main")
                .unwrap()
        );
        assert!(
            !store
                .mark_conversation_read(&member.id, "dir:main")
                .unwrap()
        );
        assert!(
            store
                .set_conversation_team(&member.id, "dir:main", &["analyst".into()], "selected", "")
                .is_err()
        );
        // The admin's task cannot be cancelled or completed by the member.
        assert!(
            !store
                .cancel_task(&member.id, &admin_task.id, "intrusion")
                .unwrap()
        );
        assert!(
            !store
                .requeue_task(&member.id, &admin_task.id, utc_now())
                .unwrap()
        );
        // Grants never match across users.
        let grant_action = store
            .create_action(
                &admin_id,
                "upload",
                None,
                None,
                "{}",
                "grant-hash",
                None,
                None,
                "p1",
            )
            .unwrap();
        let grant_approval = store
            .create_approval(
                &admin_id,
                &grant_action.id,
                "upload",
                "grant seed",
                utc_now() + chrono::Duration::hours(1),
            )
            .unwrap();
        store
            .insert_grant(
                &admin_id,
                "upload",
                "grant-hash",
                None,
                "p1",
                &grant_approval.id,
            )
            .unwrap();
        assert!(
            !store
                .matching_grant(&member.id, "upload", "grant-hash", None, "p1")
                .unwrap()
        );
        assert!(
            store
                .matching_grant(&admin_id, "upload", "grant-hash", None, "p1")
                .unwrap()
        );
        // Revoking grants touches only the acting user's rows.
        assert_eq!(store.revoke_grants(&member.id).unwrap(), 0);
        assert!(
            store
                .matching_grant(&admin_id, "upload", "grant-hash", None, "p1")
                .unwrap()
        );
        assert_eq!(store.revoke_grants(&admin_id).unwrap(), 1);
        let listed = store.list_standing_grants(&admin_id, 10).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].revoked_at.is_some());
        assert!(
            store
                .list_standing_grants(&member.id, 10)
                .unwrap()
                .is_empty()
        );
        store
            .insert_grant(
                &admin_id,
                "upload",
                "grant-hash-2",
                None,
                "p1",
                &grant_approval.id,
            )
            .unwrap();
        let active = store
            .list_standing_grants(&admin_id, 10)
            .unwrap()
            .into_iter()
            .find(|row| row.revoked_at.is_none())
            .unwrap();
        let (revoked, fresh) = store
            .revoke_standing_grant(&admin_id, &active.id)
            .unwrap()
            .unwrap();
        assert!(fresh);
        assert!(revoked.revoked_at.is_some());
        assert!(
            store
                .revoke_standing_grant(&member.id, &active.id)
                .unwrap()
                .is_none()
        );
    }

    /// The pre-existing single-operator flow keeps working end to end under
    /// the admin's id, and the worker executes a task under its owning user
    /// only: a member's task resolves member-scoped state everywhere.
    #[test]
    fn isolation_worker_processes_tasks_under_the_owning_user() {
        let store = store();
        let admin_id = admin(&store);
        let member = member(&store);

        // Admin flow: enqueue → claim → turn rows all carry the admin id.
        let admin_task = store
            .enqueue_task(
                &admin_id,
                "turn",
                "main",
                &serde_json::json!({"conversation_id": "owner"}),
                0,
                utc_now(),
            )
            .unwrap();
        assert_eq!(admin_task.user_id, admin_id);
        store
            .ensure_conversation_accepts_turns(&admin_id, "owner")
            .unwrap();
        let claimed = store.claim_task("worker-1", 30).unwrap().unwrap();
        assert_eq!(claimed.id, admin_task.id);
        assert_eq!(claimed.user_id, admin_id);
        let turn = store
            .create_turn(
                &admin_id,
                &claimed.id,
                "main",
                "owner",
                &serde_json::json!({}),
            )
            .unwrap();
        store
            .append_message(&admin_id, "owner", Some(&turn.id), Role::User, "hello")
            .unwrap();
        store
            .update_turn(&admin_id, &turn.id, "completed", &serde_json::json!({}))
            .unwrap();
        assert!(
            store
                .complete_task(&admin_id, &claimed.id, claimed.fencing_token)
                .unwrap()
        );
        let owner: String = store
            .connection()
            .unwrap()
            .query_row(
                "SELECT user_id FROM turns WHERE id = ?1",
                params![turn.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(owner, admin_id);

        // Member flow: the same pipeline under the member's id, invisible to
        // the admin and vice versa.
        store
            .ensure_conversation_accepts_turns(&member.id, "dir:main")
            .unwrap();
        store
            .append_message(&member.id, "dir:main", None, Role::User, "member hello")
            .unwrap();
        let member_task = store
            .enqueue_task(
                &member.id,
                "turn",
                "main",
                &serde_json::json!({"conversation_id": "dir:main"}),
                0,
                utc_now(),
            )
            .unwrap();
        assert_eq!(member_task.user_id, member.id);
        let claimed = store.claim_task("worker-2", 30).unwrap().unwrap();
        assert_eq!(claimed.id, member_task.id);
        assert_eq!(claimed.user_id, member.id);
        let member_turn = store
            .create_turn(
                &member.id,
                &claimed.id,
                "main",
                "dir:main",
                &serde_json::json!({}),
            )
            .unwrap();
        store
            .update_turn(
                &member.id,
                &member_turn.id,
                "completed",
                &serde_json::json!({}),
            )
            .unwrap();
        assert!(
            store
                .complete_task(&member.id, &claimed.id, claimed.fencing_token)
                .unwrap()
        );
        // The admin still cannot read the member's turn or conversation
        // state through any scoped path.
        assert!(store.get_turn(&admin_id, &member_turn.id).is_err());
        assert!(
            store
                .get_turn_by_task(&admin_id, &claimed.id)
                .unwrap()
                .is_none()
        );
        assert!(store.get_task(&admin_id, &claimed.id).is_err());
        assert!(
            store
                .list_messages(&admin_id, "dir:main", 10)
                .unwrap()
                .is_empty()
        );
    }

    /// A reply mode is per user *and* per conversation: two accounts using the
    /// same conversation id never share a setting, and an unset or corrupt
    /// value reads as text so audio never starts by accident.
    #[test]
    fn reply_mode_is_per_user_and_defaults_to_text() {
        let store = store();
        let admin_id = admin(&store);
        let member = member(&store);

        assert_eq!(store.reply_mode(&admin_id, "dir:main").unwrap(), "text");

        store
            .set_reply_mode(&admin_id, "dir:main", "voice")
            .unwrap();
        assert_eq!(store.reply_mode(&admin_id, "dir:main").unwrap(), "voice");
        // The member's identical conversation id is untouched.
        assert_eq!(store.reply_mode(&member.id, "dir:main").unwrap(), "text");

        // A different conversation of the same user is untouched.
        assert_eq!(store.reply_mode(&admin_id, "dir:other").unwrap(), "text");

        store.set_reply_mode(&admin_id, "dir:main", "text").unwrap();
        assert_eq!(store.reply_mode(&admin_id, "dir:main").unwrap(), "text");

        assert!(
            store
                .set_reply_mode(&admin_id, "dir:main", "shout")
                .is_err()
        );

        // A corrupt stored value reads as text rather than enabling audio.
        store
            .kv_set(&format!("reply_mode:{admin_id}:dir:main"), "garbage")
            .unwrap();
        assert_eq!(store.reply_mode(&admin_id, "dir:main").unwrap(), "text");
    }

    /// `pending_task_count` is per user; `pending_task_count_all` is the
    /// documented cross-user maintenance view.
    #[test]
    fn isolation_pending_counts_are_per_user() {
        let store = store();
        let admin_id = admin(&store);
        let member = member(&store);
        store
            .enqueue_task(
                &admin_id,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        store
            .enqueue_task(
                &member.id,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        store
            .enqueue_task(
                &member.id,
                "brief",
                "watcher",
                &serde_json::json!({}),
                0,
                utc_now(),
            )
            .unwrap();
        assert_eq!(store.pending_task_count(&admin_id).unwrap(), 1);
        assert_eq!(store.pending_task_count(&member.id).unwrap(), 2);
        assert_eq!(store.pending_task_count_all().unwrap(), 3);
    }

    #[test]
    fn conversation_origin_defaults_to_app_and_migration_backfills_telegram_chats() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        store.link_telegram(&admin, 10, 20).unwrap();
        store
            .ensure_conversation_accepts_turns(&admin, "20")
            .unwrap();
        store
            .ensure_conversation_accepts_turns(&admin, "other")
            .unwrap();
        assert_eq!(
            store.conversation_origin(&admin, "20").unwrap().as_deref(),
            Some("app")
        );
        // Re-run the migration's backfill statement against pre-existing rows.
        let backfill = MIGRATION_18
            .split_once("UPDATE conversations")
            .map(|(_, rest)| format!("UPDATE conversations{rest}"))
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute_batch(&backfill)
            .unwrap();
        assert_eq!(
            store.conversation_origin(&admin, "20").unwrap().as_deref(),
            Some("telegram")
        );
        assert_eq!(
            store
                .conversation_origin(&admin, "other")
                .unwrap()
                .as_deref(),
            Some("app")
        );
        assert!(store.set_conversation_origin(&admin, "other", "x").is_err());
    }

    #[test]
    fn default_scheduled_conversation_id_isolates_multiple_users() {
        let store = store();
        let admin_id = admin(&store);
        let user_a = store
            .create_user("sub-sched-a", "sched-a@example.example", "Sched A")
            .unwrap();
        let user_b = store
            .create_user("sub-sched-b", "sched-b@example.example", "Sched B")
            .unwrap();

        // Admin claims legacy `dir:main`; subsequent users receive deterministic
        // user-scoped `dir:main-<16hex>` ids without colliding.
        let admin_conv = store.default_scheduled_conversation_id(&admin_id).unwrap();
        assert_eq!(admin_conv, "dir:main");
        let a_conv = store.default_scheduled_conversation_id(&user_a.id).unwrap();
        let b_conv = store.default_scheduled_conversation_id(&user_b.id).unwrap();
        assert_ne!(a_conv, "dir:main");
        assert_ne!(b_conv, "dir:main");
        assert_ne!(a_conv, b_conv);
        assert!(a_conv.starts_with("dir:main-"));
        assert!(b_conv.starts_with("dir:main-"));

        // Deterministic on repeat calls and safe for turn/routine writes.
        assert_eq!(
            store.default_scheduled_conversation_id(&user_a.id).unwrap(),
            a_conv
        );
        assert_eq!(
            store.default_scheduled_conversation_id(&user_b.id).unwrap(),
            b_conv
        );
        store
            .ensure_conversation_accepts_turns(&user_a.id, &a_conv)
            .unwrap();
        store
            .ensure_conversation_accepts_turns(&user_b.id, &b_conv)
            .unwrap();
    }

    #[test]
    fn list_media_jobs_for_user_is_batched_ordered_and_scoped() {
        let store = store();
        let user_a = store
            .create_user("sub-mj-a", "mja@example.example", "MJ A")
            .unwrap();
        let user_b = store
            .create_user("sub-mj-b", "mjb@example.example", "MJ B")
            .unwrap();
        store
            .create_conversation(&user_a.id, "dir:mj-one", "direct", None)
            .unwrap();
        store
            .create_conversation(&user_a.id, "dir:mj-two", "direct", None)
            .unwrap();
        store
            .create_conversation(&user_b.id, "dir:mj-other", "direct", None)
            .unwrap();

        let job_1 = store
            .create_media_job(
                &user_a.id,
                "dir:mj-one",
                "main",
                "synthetic",
                crate::media_jobs::MediaKind::Image,
                "ext-a1",
            )
            .unwrap();
        let job_2 = store
            .create_media_job(
                &user_a.id,
                "dir:mj-two",
                "main",
                "synthetic",
                crate::media_jobs::MediaKind::Video,
                "ext-a2",
            )
            .unwrap();
        store
            .create_media_job(
                &user_b.id,
                "dir:mj-other",
                "main",
                "synthetic",
                crate::media_jobs::MediaKind::Audio,
                "ext-b1",
            )
            .unwrap();

        // Make job_1 newer than job_2 so we prove ordering by updated_at DESC.
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE media_jobs SET updated_at = '2099-01-01T00:00:00.000Z' WHERE id = ?1",
                params![job_1.id],
            )
            .unwrap();

        let jobs = store.list_media_jobs_for_user(&user_a.id, 10).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].id, job_1.id);
        assert_eq!(jobs[1].id, job_2.id);

        let limited = store.list_media_jobs_for_user(&user_a.id, 1).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].id, job_1.id);

        let b_jobs = store.list_media_jobs_for_user(&user_b.id, 10).unwrap();
        assert_eq!(b_jobs.len(), 1);
        assert_eq!(b_jobs[0].external_id, "ext-b1");
    }

    fn queue_for(store: &Store, user: &str, source: &str, n: usize) -> Vec<String> {
        (0..n)
            .map(|i| {
                store
                    .enqueue_task(
                        user,
                        "turn",
                        "analyst",
                        &serde_json::json!({"source": source, "text": format!("synthetic {i}")}),
                        0,
                        chrono::Utc::now(),
                    )
                    .unwrap()
                    .id
            })
            .collect()
    }

    #[test]
    fn one_users_sixteen_children_do_not_block_another_users_turn() {
        let store = Store::open_in_memory(384).unwrap();
        let a = store.admin_user_id().unwrap();
        let b = store
            .create_user("microsoft:fair-b", "fair-b@example.example", "B")
            .unwrap()
            .id;
        // A's children are queued first, so plain FIFO would run all 16 before B.
        queue_for(&store, &a, "handoff", 16);
        let b_turn = queue_for(&store, &b, "owner", 1).remove(0);
        let limits = ClaimLimits {
            max_turns_per_user: 2,
            max_active_children: 4,
        };
        let mut claimed = Vec::new();
        while let Some(task) = store.claim_task_with("w", 30, limits).unwrap() {
            claimed.push(task);
        }
        // B's turn starts within one claim cycle (the second claim: A, then B).
        let position = claimed.iter().position(|task| task.id == b_turn).unwrap();
        assert!(position <= 1, "B's turn was claimed at position {position}");
        // A never holds more than four subagent slots, and B's turn ran.
        let a_running = claimed.iter().filter(|task| task.user_id == a).count();
        assert_eq!(a_running, 4);
        assert_eq!(claimed.len(), 5);
        // A slot frees when a child finishes: the next child is claimed.
        let first = claimed.iter().find(|task| task.user_id == a).unwrap();
        assert!(
            store
                .complete_task(&a, &first.id, first.fencing_token)
                .unwrap()
        );
        assert!(store.claim_task_with("w", 30, limits).unwrap().is_some());
        assert!(store.claim_task_with("w", 30, limits).unwrap().is_none());
    }

    #[test]
    fn owner_turns_go_before_children_and_are_capped_per_user() {
        let store = Store::open_in_memory(384).unwrap();
        let a = store.admin_user_id().unwrap();
        queue_for(&store, &a, "handoff", 2);
        let owner = queue_for(&store, &a, "owner", 3);
        let limits = ClaimLimits {
            max_turns_per_user: 2,
            max_active_children: 4,
        };
        // Same priority: an owner turn goes before the older children.
        let first = store.claim_task_with("w", 30, limits).unwrap().unwrap();
        assert_eq!(first.id, owner[0]);
        let second = store.claim_task_with("w", 30, limits).unwrap().unwrap();
        // The owner-turn cap is 2 and the next claim is the user's own: with
        // round robin on running counts it can be a child, but never a third
        // owner turn.
        let rest: Vec<Task> =
            std::iter::from_fn(|| store.claim_task_with("w", 30, limits).unwrap()).collect();
        let owner_claimed = [first, second]
            .iter()
            .chain(&rest)
            .filter(|task| owner.contains(&task.id))
            .count();
        assert_eq!(owner_claimed, 2);
        assert_eq!(rest.len(), 2);
        // The unlimited wrapper keeps the old behavior for callers without limits.
        assert!(store.claim_task("w", 30).unwrap().is_some());
    }

    #[test]
    fn search_conversations_matches_content_and_title_with_bounded_utf8_snippet() {
        let store = store();
        let alice = store
            .create_user("sub-search-a", "sa@example.example", "Search Alice")
            .unwrap();

        // Conversation 1: matches message content inside a long multi-byte string.
        store
            .create_conversation_titled(
                &alice.id,
                "dir:main",
                "direct",
                None,
                Some("Daily planning"),
            )
            .unwrap();
        let prefix = "é".repeat(90);
        let suffix = "🚀".repeat(90);
        let long_msg = format!("{prefix}   quarterly\n\tINVOICE-42   summary   {suffix}");
        store
            .append_message(&alice.id, "dir:main", None, Role::Assistant, &long_msg)
            .unwrap();
        // Older matching message in the same conversation: deduplication keeps newest.
        let older = store
            .append_message(
                &alice.id,
                "dir:main",
                None,
                Role::User,
                "earlier INVOICE-42 question",
            )
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE messages SET created_at = '2026-01-01T00:00:00.000Z' WHERE id = ?1",
                params![older.id],
            )
            .unwrap();
        // Tool/system messages must not be searched.
        store
            .append_message(
                &alice.id,
                "dir:main",
                None,
                Role::Tool,
                "hidden tool INVOICE-42 payload",
            )
            .unwrap();

        // Conversation 2: matches only by conversation title, no messages.
        store
            .create_conversation_titled(
                &alice.id,
                "room:tax",
                "room",
                None,
                Some("Quarterly Invoice Archive"),
            )
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE conversations SET updated_at = '2026-01-02T00:00:00.000Z' WHERE id = 'room:tax'",
                [],
            )
            .unwrap();

        // Queries shorter than 2 characters return empty.
        assert!(
            store
                .search_conversations(&alice.id, " ", None, 20)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .search_conversations(&alice.id, "a", None, 20)
                .unwrap()
                .is_empty()
        );

        let hits = store
            .search_conversations(&alice.id, "invoice", None, 20)
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].conversation_id, "dir:main");
        assert_eq!(hits[0].bot, "main");
        assert_eq!(hits[0].title, "Daily planning");
        assert_eq!(hits[0].role, "assistant");
        assert!(hits[0].snippet.contains("INVOICE-42"));
        assert!(!hits[0].snippet.contains('\n'));
        assert!(!hits[0].snippet.contains('\t'));
        assert!(hits[0].snippet.chars().count() <= 160);

        assert_eq!(hits[1].conversation_id, "room:tax");
        assert_eq!(hits[1].title, "Quarterly Invoice Archive");
        assert_eq!(hits[1].snippet, "Quarterly Invoice Archive");
    }

    #[test]
    fn search_conversations_filters_by_bot_isolates_users_and_escapes_like() {
        let store = store();
        let alice = store
            .create_user("sub-search-iso-a", "iso-a@example.example", "Iso Alice")
            .unwrap();
        let bob = store
            .create_user("sub-search-iso-b", "iso-b@example.example", "Iso Bob")
            .unwrap();

        store
            .create_conversation_titled(&alice.id, "dir:analyst", "direct", None, Some("Budget"))
            .unwrap();
        store
            .append_message(
                &alice.id,
                "dir:analyst",
                None,
                Role::Assistant,
                "Progress is 100% done for Q_1\\2026",
            )
            .unwrap();

        // Bound extra chat for writer bot.
        store
            .create_conversation_titled(
                &alice.id,
                "dir:chat-0123456789ab",
                "direct",
                None,
                Some("Draft"),
            )
            .unwrap();
        store
            .bind_bot_chat(&alice.id, "dir:chat-0123456789ab", "writer", None)
            .unwrap();
        store
            .append_message(
                &alice.id,
                "dir:chat-0123456789ab",
                None,
                Role::User,
                "Progress note for writer",
            )
            .unwrap();

        // Bob has a conversation with the same keyword; Alice must never see it.
        store
            .create_conversation_titled(&bob.id, "dir:bob-chat", "direct", None, Some("Bob Secret"))
            .unwrap();
        store
            .append_message(
                &bob.id,
                "dir:bob-chat",
                None,
                Role::User,
                "Progress 100% secret bob-only",
            )
            .unwrap();

        // Bot filter restricts to matching bot.
        let writer_hits = store
            .search_conversations(&alice.id, "Progress", Some("writer"), 20)
            .unwrap();
        assert_eq!(writer_hits.len(), 1);
        assert_eq!(writer_hits[0].conversation_id, "dir:chat-0123456789ab");
        assert_eq!(writer_hits[0].bot, "writer");

        let analyst_hits = store
            .search_conversations(&alice.id, "Progress", Some("analyst"), 20)
            .unwrap();
        assert_eq!(analyst_hits.len(), 1);
        assert_eq!(analyst_hits[0].conversation_id, "dir:analyst");

        // Strict UID isolation.
        let alice_hits = store
            .search_conversations(&alice.id, "bob-only", None, 20)
            .unwrap();
        assert!(alice_hits.is_empty());
        let bob_hits = store
            .search_conversations(&bob.id, "writer", None, 20)
            .unwrap();
        assert!(bob_hits.is_empty());

        // LIKE wildcards (`%`, `_`, `\`) are escaped and matched literally.
        assert_eq!(
            store
                .search_conversations(&alice.id, "100%", None, 20)
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .search_conversations(&alice.id, "%%", None, 20)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .search_conversations(&alice.id, "__", None, 20)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .search_conversations(&alice.id, "Q_1\\2026", None, 20)
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .search_conversations(&alice.id, "Qx1\\2026", None, 20)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn branch_conversation_copies_messages_artifacts_and_bot_binding() {
        let store = store();
        let alice = store
            .create_user("sub-branch-a", "ba@example.example", "Branch Alice")
            .unwrap();
        let bob = store
            .create_user("sub-branch-b", "bb@example.example", "Branch Bob")
            .unwrap();

        store
            .create_conversation_titled(
                &alice.id,
                "dir:chat-parent",
                "direct",
                None,
                Some("Parent"),
            )
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO bot_chats(conversation_id, user_id, bot_id, carried_from, created_at)
                 VALUES ('dir:chat-parent', ?1, 'analyst', NULL, '2026-01-01T00:00:00.000Z')",
                params![alice.id],
            )
            .unwrap();

        let m1 = store
            .append_message(&alice.id, "dir:chat-parent", None, Role::User, "first")
            .unwrap();
        store
            .record_conversation_artifact(
                &alice.id,
                "dir:chat-parent",
                None,
                "report",
                "hash-before",
                "before.pdf",
                Some("Before"),
            )
            .unwrap();
        let m2 = store
            .append_message(
                &alice.id,
                "dir:chat-parent",
                None,
                Role::Assistant,
                "second",
            )
            .unwrap();
        let _m3 = store
            .append_message(
                &alice.id,
                "dir:chat-parent",
                None,
                Role::User,
                "third after branch",
            )
            .unwrap();

        // Cross-user branch must fail.
        assert!(
            store
                .branch_conversation(
                    &bob.id,
                    "dir:chat-bob",
                    "direct",
                    Some("Steal"),
                    "dir:chat-parent",
                    &m2.id,
                )
                .is_err()
        );

        store
            .branch_conversation(
                &alice.id,
                "dir:chat-branch",
                "direct",
                Some("Branch"),
                "dir:chat-parent",
                &m2.id,
            )
            .unwrap();

        let branched = store
            .get_conversation(&alice.id, "dir:chat-branch")
            .unwrap()
            .unwrap();
        assert_eq!(
            branched.branched_from.as_deref(),
            Some(format!("dir:chat-parent:{}", m2.id).as_str())
        );
        let parent = store
            .get_conversation(&alice.id, "dir:chat-parent")
            .unwrap()
            .unwrap();
        assert_eq!(parent.branch_count, 1);

        let msgs = store
            .list_messages(&alice.id, "dir:chat-branch", 50)
            .unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].content, m1.content);
        assert_eq!(msgs[1].content, m2.content);

        let bound_bot: Option<String> = store
            .connection()
            .unwrap()
            .query_row(
                "SELECT bot_id FROM bot_chats WHERE conversation_id = 'dir:chat-branch' AND user_id = ?1",
                params![alice.id],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(bound_bot.as_deref(), Some("analyst"));

        let artifacts = store
            .list_conversation_artifacts(&alice.id, "dir:chat-branch")
            .unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].hash, "hash-before");
    }

    #[test]
    fn prompt_templates_routine_runs_library_meta_and_documents_are_uid_scoped() {
        let store = store();
        let alice = store
            .create_user("sub-prod-a", "pa@example.example", "Prod Alice")
            .unwrap();
        let bob = store
            .create_user("sub-prod-b", "pb@example.example", "Prod Bob")
            .unwrap();

        // Prompt templates
        let tpl = store
            .upsert_prompt_template(
                &alice.id,
                "/brief-me",
                "Morning Brief",
                "Summarize my inbox",
                Some("main"),
            )
            .unwrap();
        assert_eq!(tpl.slash, "brief-me");
        assert_eq!(store.list_prompt_templates(&alice.id).unwrap().len(), 1);
        assert!(store.list_prompt_templates(&bob.id).unwrap().is_empty());
        assert!(!store.delete_prompt_template(&bob.id, "brief-me").unwrap());
        assert!(store.delete_prompt_template(&alice.id, "brief-me").unwrap());

        // Routine runs
        let run_id = store
            .record_routine_run_start(&alice.id, "morning_brief")
            .unwrap();
        store
            .record_routine_run_finish(&alice.id, &run_id, "completed", Some("All good"), None)
            .unwrap();
        let runs = store
            .list_routine_runs(&alice.id, "morning_brief", 10)
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "completed");
        assert!(
            store
                .list_routine_runs(&bob.id, "morning_brief", 10)
                .unwrap()
                .is_empty()
        );

        // Library meta
        let tags = vec!["tax".to_owned(), "2026".to_owned()];
        let meta = store
            .upsert_library_meta(&alice.id, "sha-123", Some("Tax Return"), Some(&tags))
            .unwrap();
        assert_eq!(meta.display_name.as_deref(), Some("Tax Return"));
        assert_eq!(meta.tags, tags);
        store
            .mark_library_deleted(&alice.id, "sha-123", true)
            .unwrap();
        let map = store.get_library_meta_map(&alice.id).unwrap();
        assert!(map["sha-123"].deleted_at.is_some());
        assert!(store.get_library_meta_map(&bob.id).unwrap().is_empty());

        // Indexed documents
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO documents(id, source_path, sha256, title, mime, pages, status, error, created_at, updated_at, user_id)
                 VALUES ('doc-1', '/tmp/d.txt', 'sha-d1', 'Doc One', 'text/plain', 1, 'ready', NULL, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', ?1)",
                params![alice.id],
            )
            .unwrap();
        assert_eq!(store.list_indexed_documents(&alice.id).unwrap().len(), 1);
        assert!(store.list_indexed_documents(&bob.id).unwrap().is_empty());
        assert!(!store.delete_indexed_document(&bob.id, "doc-1").unwrap());
        assert!(store.delete_indexed_document(&alice.id, "doc-1").unwrap());
        assert!(store.list_indexed_documents(&alice.id).unwrap().is_empty());
    }

    #[test]
    fn migration_58_custom_tools_and_mcp_are_uid_scoped() {
        let store = store();
        let version: i64 = store
            .connection()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert!(version >= 58);

        let alice = store
            .create_user("sub-ct-a", "ca@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-ct-b", "cb@example.example", "Bob")
            .unwrap();

        let saved_tool = store
            .upsert_custom_tool(
                &alice.id,
                &CustomToolUpsert {
                    slug: "fx_rate".into(),
                    name: "FX Rate".into(),
                    description: "Fetch FX".into(),
                    kind: "http".into(),
                    config: serde_json::json!({"method": "GET", "url_template": "https://api.example.com/fx"}),
                    parameters_schema: serde_json::json!({"type": "object"}),
                    read_only: true,
                    enabled: true,
                },
            )
            .unwrap();
        assert_eq!(saved_tool.slug, "fx_rate");
        assert_eq!(store.count_custom_tools(&alice.id).unwrap(), 1);
        assert_eq!(store.count_custom_tools(&bob.id).unwrap(), 0);
        assert!(store.get_custom_tool(&bob.id, "fx_rate").unwrap().is_none());
        assert!(!store.delete_custom_tool(&bob.id, "fx_rate").unwrap());
        assert!(store.delete_custom_tool(&alice.id, "fx_rate").unwrap());

        let saved_mcp = store
            .upsert_custom_mcp_server(
                &alice.id,
                &CustomMcpServerUpsert {
                    slug: "my_mcp".into(),
                    name: "My MCP".into(),
                    description: "Custom server".into(),
                    url: "https://mcp.example.com/sse".into(),
                    auth_header: "Authorization".into(),
                    auth_scheme: "bearer".into(),
                    has_api_key: true,
                    enabled: true,
                },
            )
            .unwrap();
        assert_eq!(saved_mcp.slug, "my_mcp");
        assert_eq!(store.count_custom_mcp_servers(&alice.id).unwrap(), 1);
        assert_eq!(store.count_custom_mcp_servers(&bob.id).unwrap(), 0);
        assert!(
            store
                .get_custom_mcp_server(&bob.id, "my_mcp")
                .unwrap()
                .is_none()
        );
        assert!(!store.delete_custom_mcp_server(&bob.id, "my_mcp").unwrap());
        assert!(store.delete_custom_mcp_server(&alice.id, "my_mcp").unwrap());
    }

    #[test]
    fn migration_59_routine_circuit_breaker_audit_filters_and_skill_proposals() {
        let store = store();
        let version: i64 = store
            .connection()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 68);

        let alice = store
            .create_user("sub-59-a", "a59@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-59-b", "b59@example.example", "Bob")
            .unwrap();

        // 1) Routine 3-strike circuit breaker + reset on completion and re-enable.
        crate::scheduler::ensure_daily_routine(
            &store,
            &alice.id,
            "morning_brief",
            "08:00",
            chrono_tz::UTC,
        )
        .unwrap();
        for n in 1..=2 {
            let run = store
                .record_routine_run_start(&alice.id, "morning_brief")
                .unwrap();
            store
                .record_routine_run_finish(
                    &alice.id,
                    &run,
                    "failed",
                    None,
                    Some(&format!("err {n}")),
                )
                .unwrap();
        }
        let row = store
            .list_routines(&alice.id)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "morning_brief")
            .unwrap();
        assert!(row.enabled);
        assert_eq!(row.consecutive_failures, 2);
        assert!(row.paused_reason.is_none());

        // One success resets failures to 0.
        let ok_run = store
            .record_routine_run_start(&alice.id, "morning_brief")
            .unwrap();
        store
            .record_routine_run_finish(&alice.id, &ok_run, "completed", Some("ok"), None)
            .unwrap();
        let row = store
            .list_routines(&alice.id)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "morning_brief")
            .unwrap();
        assert!(row.enabled);
        assert_eq!(row.consecutive_failures, 0);

        // 3 consecutive failures auto-pause and emit routine.auto_paused audit + event.
        for n in 1..=3 {
            let run = store
                .record_routine_run_start(&alice.id, "morning_brief")
                .unwrap();
            store
                .record_routine_run_finish(
                    &alice.id,
                    &run,
                    "failed",
                    None,
                    Some(&format!("provider down #{n}")),
                )
                .unwrap();
        }
        let row = store
            .list_routines(&alice.id)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "morning_brief")
            .unwrap();
        assert!(!row.enabled);
        assert_eq!(row.consecutive_failures, 3);
        assert!(
            row.paused_reason
                .as_deref()
                .unwrap_or_default()
                .contains("Auto-paused after 3 consecutive failures")
        );

        let paused_audits = store
            .query_audit(&AuditFilter {
                scoped_user_id: Some(&alice.id),
                event: Some("routine.auto_paused"),
                limit: 10,
                ..AuditFilter::default()
            })
            .unwrap();
        assert_eq!(paused_audits.len(), 1);
        assert!(
            store
                .query_audit(&AuditFilter {
                    scoped_user_id: Some(&bob.id),
                    actor: Some(&alice.id), // must be ignored when scoped_user_id is set
                    limit: 50,
                    ..AuditFilter::default()
                })
                .unwrap()
                .is_empty()
        );

        // Re-enabling resets strikes and paused_reason.
        crate::scheduler::set_routine_enabled(&store, &alice.id, "morning_brief", true).unwrap();
        let row = store
            .list_routines(&alice.id)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "morning_brief")
            .unwrap();
        assert!(row.enabled);
        assert_eq!(row.consecutive_failures, 0);
        assert!(row.paused_reason.is_none());

        // 2) UID-scoped skill proposals.
        let prop = store
            .create_skill_proposal(
                &alice.id,
                "weekly-kpi",
                "Weekly KPI",
                "Summarize weekly KPIs",
                "# Weekly KPI\n\nCollect figures then format summary.",
                "Derived from owner Q3 workflow",
                Some("dir:main"),
                Some("analyst"),
            )
            .unwrap();
        assert_eq!(prop.status, "pending");
        assert!(
            store
                .list_skill_proposals(&bob.id, Some("pending"))
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .decide_skill_proposal(&bob.id, &prop.id, "approved")
                .unwrap()
                .is_none()
        );
        let approved = store
            .decide_skill_proposal(&alice.id, &prop.id, "approved")
            .unwrap()
            .unwrap();
        assert_eq!(approved.status, "approved");
        assert!(approved.decided_at.is_some());
        // Cannot decide twice.
        assert!(
            store
                .decide_skill_proposal(&alice.id, &prop.id, "rejected")
                .unwrap()
                .is_none()
        );
    }
}
