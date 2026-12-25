//! Tool execution gateway: allowlist, approvals, standing grants, policy
//! scanning, and the audit ledger.
//!
//! **Authority is per user** (phase 5 of the multi-user reconstruction). The
//! gateway holds no acting-user field: every call carries a [`ToolContext`]
//! whose `user_id` scopes the action, approval, and grant rows it touches.
//! A user decides only their own pending approvals; the admin sees every
//! audit row but has no power to decide a member's approval. Grants match
//! only within the granting user's rows. Policy scanning stays a global
//! server policy with one version hash for everyone, so its invalidation
//! semantics do not change.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Duration;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

use crate::domain::{Action, Approval, ApprovalState, Id, LlmMessage};
use crate::error::{Result, SeraError};
use crate::github_connector::{GithubConnector, TOOL_PREFIX as GITHUB_PREFIX};
use crate::plugin_runtime::{PREFIX as PLUGIN_PREFIX, PluginTools};
use crate::policy::Policy;
use crate::store::Store;
use crate::user_secrets::UserSecrets;
use crate::util::{canonical_hash, canonical_json, sha256_hex, truncate_chars};
use crate::vault::Redactor;
use crate::vault_providers::ResolvedValues;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default)]
    pub external_effect: bool,
}

/// Tools that need owner approval: they delete or irreversibly overwrite
/// user data, or send something to a third party that cannot be recalled.
/// Every other tool runs on the model's judgement. Listed in
/// `docs/approvals.md`; keep the two in sync.
pub const DESTRUCTIVE_TOOLS: &[&str] = &[
    "memory_delete",
    "agentmail_send",
    "telegram_send_document",
    "onedrive_upload",
    "local_write",
    "local_export",
    "github_create_issue",
    "github_comment_issue",
    "todoist_add_task",
    "todoist_complete_task",
    "slack_post_message",
    "whatsapp_send_message",
    "whatsapp_send_template",
    // 0.70: sends a member file to a third-party website.
    "browser_upload",
    // 0.73: runs the project's configured check command (starts a process).
    "project_check",
    // 0.74.1: sends email to third parties via the member's own SMTP mailbox.
    "mail_send",
    // 0.74.25: replies to an email via the member's own SMTP mailbox.
    "mail_reply",
    // 0.74.5: change or destroy mailbox contents (flags, move, delete).
    "mail_flag",
    "mail_move",
    "mail_delete",
    // 0.75.0: persisting or deleting reusable custom tools requires owner approval.
    "custom_tool_save",
    "custom_tool_delete",
    // 0.75.1: creating, modifying, toggling, or deleting scheduled routines from chat.
    "routine_save",
    "routine_toggle",
    "routine_delete",
    // 0.75.5: input on the member's own PC through DeskDive. The tool also
    // refuses standing grants and auto-approve itself.
    "pc_act",
    // 0.64: `whatsapp_link_send` is not here. It only reaches the member's own
    // allowed chats, under per-minute and daily caps (owner decision).
];

/// Generate a plain-English one-sentence headline explaining what an approval
/// card authorizes (v0.75.1). Falls back cleanly to a tool-supplied summary or
/// generic action description when specific fields are absent.
pub fn human_approval_headline(bot: &str, tool: &str, args: &Value, tool_summary: &str) -> String {
    let who = if bot.trim().is_empty() {
        "Bot"
    } else {
        bot.trim()
    };
    let str_arg = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 80))
    };
    let sentence = match tool {
        "mail_send" | "agentmail_send" => {
            let to = str_arg("to").unwrap_or_else(|| "a recipient".into());
            let subj = str_arg("subject");
            match subj {
                Some(s) => format!("{who} wants to send an email to {to} (\"{s}\")."),
                None => format!("{who} wants to send an email to {to}."),
            }
        }
        "mail_reply" => {
            let uid = str_arg("uid").unwrap_or_else(|| "a thread".into());
            format!("{who} wants to reply to email {uid}.")
        }
        "mail_delete" => {
            let uid = str_arg("uid").unwrap_or_else(|| "an email".into());
            format!("{who} wants to permanently delete email {uid}.")
        }
        "mail_move" => {
            let dest = str_arg("to_folder")
                .or_else(|| str_arg("folder"))
                .unwrap_or_else(|| "another folder".into());
            format!("{who} wants to move an email to \"{dest}\".")
        }
        "mail_flag" => format!("{who} wants to update mailbox flags on a message."),
        "onedrive_upload" => {
            let dest = str_arg("path")
                .or_else(|| str_arg("dest"))
                .or_else(|| str_arg("destination"))
                .unwrap_or_else(|| "OneDrive".into());
            format!("{who} wants to upload a file to OneDrive ({dest}).")
        }
        crate::computer_control::PC_ACT_TOOL => {
            crate::computer_control::approval_headline(who, args)
        }
        "local_write" | "local_export" => {
            let dest = str_arg("path")
                .or_else(|| str_arg("dest"))
                .or_else(|| str_arg("destination"))
                .unwrap_or_else(|| "your shared PC folder".into());
            format!("{who} wants to write a file to your PC ({dest}).")
        }
        "github_create_issue" => {
            let repo = str_arg("repo").unwrap_or_else(|| "a repository".into());
            let title = str_arg("title");
            match title {
                Some(t) => format!("{who} wants to open GitHub issue \"{t}\" in {repo}."),
                None => format!("{who} wants to open a GitHub issue in {repo}."),
            }
        }
        "github_comment_issue" => {
            let repo = str_arg("repo").unwrap_or_else(|| "a GitHub thread".into());
            format!("{who} wants to comment on a GitHub issue/PR in {repo}.")
        }
        "slack_post_message" => {
            let ch = str_arg("channel").unwrap_or_else(|| "a Slack channel".into());
            format!("{who} wants to post a Slack message to {ch}.")
        }
        "whatsapp_send_message" | "whatsapp_send_template" => {
            let to = str_arg("to")
                .or_else(|| str_arg("recipient"))
                .unwrap_or_else(|| "a contact".into());
            format!("{who} wants to send a WhatsApp Business message to {to}.")
        }
        "browser_upload" => {
            let selector = str_arg("selector").unwrap_or_else(|| "the active page".into());
            format!("{who} wants to upload a file into browser field {selector}.")
        }
        "project_check" => {
            let slug = str_arg("slug").unwrap_or_else(|| "your project".into());
            format!("{who} wants to run the check command in project \"{slug}\".")
        }
        "memory_delete" => {
            let id = str_arg("id").unwrap_or_else(|| "a memory".into());
            format!("{who} wants to delete stored memory {id}.")
        }
        "custom_tool_save" => {
            let slug = str_arg("slug").unwrap_or_else(|| "custom".into());
            format!("{who} wants to save reusable custom tool custom.{slug}.")
        }
        "custom_tool_delete" => {
            let slug = str_arg("slug").unwrap_or_else(|| "custom".into());
            format!("{who} wants to delete custom tool custom.{slug}.")
        }
        "routine_save" => {
            let name = str_arg("name").unwrap_or_else(|| "routine".into());
            let kind = str_arg("kind").unwrap_or_else(|| "daily".into());
            format!("{who} wants to save scheduled routine \"{name}\" ({kind}).")
        }
        "routine_toggle" => {
            let name = str_arg("name").unwrap_or_else(|| "routine".into());
            let action = if args.get("enabled").and_then(Value::as_bool) == Some(false) {
                "pause"
            } else {
                "enable"
            };
            format!("{who} wants to {action} scheduled routine \"{name}\".")
        }
        "routine_delete" => {
            let name = str_arg("name").unwrap_or_else(|| "routine".into());
            format!("{who} wants to delete scheduled routine \"{name}\".")
        }
        "todoist_add_task" | "todoist_complete_task" => {
            format!("{who} wants to update a Todoist task.")
        }
        "telegram_send_document" => {
            format!("{who} wants to send a document to your Telegram chat.")
        }
        _ => {
            let custom = tool_summary.trim();
            if !custom.is_empty() && custom != "External action requires approval" {
                if custom.starts_with(who) {
                    custom.to_owned()
                } else {
                    format!("{who}: {custom}")
                }
            } else {
                format!("{who} wants to run {tool}.")
            }
        }
    };
    truncate_chars(&sentence, 260)
}

/// Tools that only deliver a file to the acting member's own chat (0.68+1:
/// owner decision). When the member keeps "send files to my own chats
/// without asking" on (the default), they run without an approval card,
/// under a daily cap, and every send is audited.
pub const OWN_CHAT_DELIVERY_TOOLS: &[&str] = &["telegram_send_document"];
/// Own-chat deliveries per member per day before approval is asked again.
pub const OWN_CHAT_DAILY_CAP: i64 = 50;

/// Audit reason recorded when the owner's YOLO setting approved a call.
pub const YOLO_AUDIT_REASON: &str = "auto-approved by user YOLO setting";
/// Audit reason recorded when a YOLO setting approved a call (0.28: the
/// setting may also have been enabled by the bot itself via `yolo_toggle`).
pub const YOLO_SELF_AUDIT_REASON: &str = "auto-approved by YOLO enabled in this conversation";

/// Risk class of a tool by name: true when it needs approval.
pub fn is_destructive_tool(name: &str) -> bool {
    DESTRUCTIVE_TOOLS.contains(&name)
}

/// Risk classification for gated tool approvals (`0.75.3`).
///
/// Tightens approval expiration windows so critical destructive or outbound
/// operations never linger indefinitely in the approval queue:
/// - `critical`: capped at 10 minutes
/// - `elevated`: capped at 60 minutes
/// - `standard`: uses the configured server ceiling
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRiskTier {
    Critical,
    Elevated,
    Standard,
}

impl ApprovalRiskTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Elevated => "elevated",
            Self::Standard => "standard",
        }
    }

    pub fn max_ttl(self, configured_max: Duration) -> Duration {
        match self {
            Self::Critical => configured_max.min(Duration::minutes(10)),
            Self::Elevated => configured_max.min(Duration::minutes(60)),
            Self::Standard => configured_max,
        }
    }
}

/// Deterministic risk tier classification for a tool name (`0.75.3`).
pub fn approval_risk_tier(tool: &str) -> ApprovalRiskTier {
    match tool.trim() {
        "memory_delete" | "mail_delete" | "mail_send" | "agentmail_send" | "mail_reply"
        | "local_write" | "local_export" | "project_check" | "custom_tool_save"
        | "custom_tool_delete" | "routine_delete" | "pc_act" => ApprovalRiskTier::Critical,
        other
            if is_destructive_tool(other)
                || other.starts_with("plugin.")
                || other.starts_with("custom_mcp.") =>
        {
            ApprovalRiskTier::Elevated
        }
        _ => ApprovalRiskTier::Standard,
    }
}

impl ToolSpec {
    /// True when the gateway requires approval before running this tool.
    pub fn destructive(&self) -> bool {
        is_destructive_tool(&self.name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolContext {
    /// The acting user's id — the authoritative scope for every user-owned
    /// row this context touches (phase 2). Never model-controlled.
    pub user_id: String,
    /// Audit actor string, kept for the audit ledger's backward-compatible
    /// readers; it mirrors `user_id` ("system" appears only for maintenance
    /// paths that have no acting user).
    pub actor: String,
    pub bot: String,
    pub task_id: Option<Id>,
    pub turn_id: Option<Id>,
    pub conversation_id: Option<Id>,
    pub allowed_tools: HashSet<String>,
    pub require_approval: HashSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolOutput {
    /// Text returned to the model and scanned before it crosses a trust boundary.
    pub content: String,
    pub data: Option<Value>,
    pub artifact_path: Option<String>,
    pub artifact_hash: Option<String>,
    pub filename: Option<String>,
    pub destination: Option<String>,
    /// Typed cards for clients. Empty when the tool only returned text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<crate::result_cards::ResultCard>,
}

/// One further artifact a tool listed for the owner, beside its primary one
/// (0.24). Built by [`crate::maker::list_saved_artifact`] from a file the call
/// itself saved; the gateway never reads it from a tool's `data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraArtifact {
    pub hash: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub title: Option<String>,
}

/// Run one tool call inside its own artifact record. Returns the output and
/// the extra artifacts the call listed. Only files the call saved can be
/// listed, so a hash named in a tool's `data`, an earlier call's file or
/// another user's file never reaches the conversation library.
async fn run_tool_call(
    tool: &dyn Tool,
    args: Value,
    context: &ToolContext,
) -> (Result<ToolOutput>, Vec<ExtraArtifact>) {
    let calls = Arc::new(Mutex::new(crate::maker::CallArtifacts::default()));
    let output = crate::maker::CALL_ARTIFACTS
        .scope(calls.clone(), tool.execute(args, context))
        .await;
    let listed = calls
        .lock()
        .map(|calls| calls.listed.clone())
        .unwrap_or_default();
    (output, listed)
}

/// A lowercase or uppercase 64-digit hex SHA-256, as artifact hashes are.
fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug, Clone)]
pub struct ApprovalDetails {
    pub summary: String,
    pub destination: Option<String>,
    pub artifact_hash: Option<String>,
}

impl Default for ApprovalDetails {
    fn default() -> Self {
        Self {
            summary: "External action requires approval".into(),
            destination: None,
            artifact_hash: None,
        }
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;

    fn approval_details(&self, _args: &Value) -> Result<ApprovalDetails> {
        Ok(ApprovalDetails::default())
    }

    /// The approval text and destination for this call. Defaults to
    /// [`Tool::approval_details`]. A tool whose destination is known only at
    /// run time (the page a browser secret is typed into) overrides it.
    async fn approval_details_for(
        &self,
        args: &Value,
        _context: &ToolContext,
    ) -> Result<ApprovalDetails> {
        self.approval_details(args)
    }

    /// The destination this call would act on right now. When `Some`, an
    /// approved action is dispatched only if its approved destination is the
    /// same; otherwise it is invalidated and needs a new approval. `None`
    /// (the default) skips the check.
    async fn live_destination(
        &self,
        _args: &Value,
        _context: &ToolContext,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// Whether an approval asked for at `asked_at` no longer covers what the
    /// call would act on now, although the destination reads the same. A tool
    /// that acts inside a session (computer control) says yes once another
    /// session has started. The action is then invalidated, like one whose
    /// destination changed. Defaults to no.
    async fn approval_outdated(
        &self,
        _asked_at: chrono::DateTime<chrono::Utc>,
        _context: &ToolContext,
    ) -> bool {
        false
    }

    /// Whether the conversation's auto-approve switch may approve this call
    /// without the owner. Defaults to yes.
    async fn auto_approve_allowed(&self, _args: &Value, _context: &ToolContext) -> bool {
        true
    }

    /// Whether this call needs approval. Defaults to the central destructive
    /// list by tool name; a tool whose risk depends on its arguments (for
    /// example a Composio slug) overrides it.
    fn requires_approval(&self, _args: &Value) -> bool {
        self.spec().destructive()
    }

    /// Whether the owner's "always" choice may remember this call. A call that
    /// is too sensitive for a standing grant (a vault secret typed into a
    /// page) returns false: "always" then acts as "once" and asks again.
    fn allow_standing_grant(&self, _args: &Value) -> bool {
        true
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput>;
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
    specs: BTreeMap<String, ToolSpec>,
}

impl ToolRegistry {
    pub fn register<T: Tool + 'static>(&mut self, tool: T) -> Result<()> {
        let spec = tool.spec();
        if spec.name.is_empty() || self.specs.contains_key(&spec.name) {
            return Err(SeraError::Config(format!(
                "invalid or duplicate tool name: {}",
                spec.name
            )));
        }
        self.specs.insert(spec.name.clone(), spec);
        self.tools.insert(tool.spec().name, Arc::new(tool));
        Ok(())
    }

    pub fn register_arc(&mut self, tool: Arc<dyn Tool>) -> Result<()> {
        let spec = tool.spec();
        if spec.name.is_empty() || self.specs.contains_key(&spec.name) {
            return Err(SeraError::Config(format!(
                "invalid or duplicate tool name: {}",
                spec.name
            )));
        }
        self.specs.insert(spec.name.clone(), spec);
        self.tools.insert(tool.spec().name, tool);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn is_registered(&self, name: &str) -> bool {
        self.specs.contains_key(name)
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.specs.values().cloned().collect()
    }

    pub fn tools_for(&self, names: &[String]) -> Vec<ToolSpec> {
        names
            .iter()
            .filter_map(|name| self.specs.get(name).cloned())
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToolOutcome {
    Completed(ToolOutput),
    PendingApproval {
        approval_id: Id,
        action_id: Id,
        summary: String,
        destination: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Once,
    Always,
    Deny,
}

#[derive(Debug, Clone)]
pub struct DecisionResult {
    pub approval: Approval,
    pub action: Action,
    pub resume_task: bool,
}

#[derive(Clone)]
pub struct Gateway {
    store: Store,
    policy: Arc<Policy>,
    registry: ToolRegistry,
    approval_expiry: Duration,
    standing_consent: bool,
    /// Honour bot `require_approval` lists for non-destructive tools.
    respect_bot_lists: bool,
    /// Vault redaction source; `None` leaves tool output untouched.
    vault: Option<Arc<UserSecrets>>,
    /// Values recently read from a password manager, scrubbed with the vault.
    resolved: Arc<ResolvedValues>,
    /// Per-user plugin tools (`plugin.<slug>.<tool>`). They are not in the
    /// registry: each user sees only the plugins they have enabled.
    plugins: Option<PluginTools>,
    /// The native GitHub connector's tools (`github.<tool>`), per user.
    github: Option<GithubConnector>,
    /// Per-user Custom Tools Studio tools (`custom.<slug>`), v0.75.0.
    custom_tools: Option<crate::custom_tools::CustomTools>,
}

impl Gateway {
    pub fn new(
        store: Store,
        policy: Arc<Policy>,
        registry: ToolRegistry,
        approval_expiry_hours: i64,
        standing_consent: bool,
    ) -> Self {
        Self {
            store,
            policy,
            registry,
            approval_expiry: Duration::hours(approval_expiry_hours.max(1)),
            standing_consent,
            respect_bot_lists: false,
            vault: None,
            resolved: Arc::default(),
            plugins: None,
            github: None,
            custom_tools: None,
        }
    }

    /// Serve the installed marketplace plugins' tools to their users.
    pub fn with_plugin_tools(mut self, plugins: PluginTools) -> Self {
        self.plugins = Some(plugins);
        self
    }

    /// Serve the native GitHub connector's tools to the members signed in to it.
    pub fn with_github(mut self, github: GithubConnector) -> Self {
        self.github = Some(github);
        self
    }

    /// Serve user-defined Custom Tools Studio tools (`custom.<slug>`).
    pub fn with_custom_tools(mut self, custom_tools: crate::custom_tools::CustomTools) -> Self {
        self.custom_tools = Some(custom_tools);
        self
    }

    /// The custom tools runtime, when wired.
    pub fn custom_tools(&self) -> Option<&crate::custom_tools::CustomTools> {
        self.custom_tools.as_ref()
    }

    /// Specs for the user's enabled plugin, native GitHub, and custom tools.
    /// Each returned spec is added to `context.allowed_tools`.
    pub async fn enable_plugin_tools(&self, context: &mut ToolContext) -> Vec<ToolSpec> {
        self.enable_plugin_tools_scoped(context, false, &std::collections::BTreeSet::new())
            .await
    }

    /// Scoped variant of [`Gateway::enable_plugin_tools`] honoring `strict_tools`
    /// and preloaded `active_packs` (`"custom"`).
    pub async fn enable_plugin_tools_scoped(
        &self,
        context: &mut ToolContext,
        strict_tools: bool,
        active_packs: &std::collections::BTreeSet<String>,
    ) -> Vec<ToolSpec> {
        let mut raw_plugin_specs = match &self.plugins {
            Some(plugins) => plugins.specs_for(&context.user_id).await,
            None => Vec::new(),
        };
        if let Some(github) = &self.github {
            raw_plugin_specs.extend(github.specs_for(&context.user_id).await);
        }
        let mut specs = Vec::new();
        for spec in raw_plugin_specs {
            if !strict_tools || context.allowed_tools.contains(&spec.name) {
                context.allowed_tools.insert(spec.name.clone());
                specs.push(spec);
            }
        }
        if let Some(custom) = &self.custom_tools {
            let custom_pack_active = active_packs.contains("custom");
            for spec in custom.specs_for(&context.user_id) {
                if !strict_tools || custom_pack_active || context.allowed_tools.contains(&spec.name)
                {
                    context.allowed_tools.insert(spec.name.clone());
                    specs.push(spec);
                }
            }
        }
        specs
    }

    /// The plugin runtime, when one is wired (the API clears its tool cache
    /// after a sign-in or sign-out).
    pub fn plugin_tools(&self) -> Option<&PluginTools> {
        self.plugins.as_ref()
    }

    /// One line per marketplace app the user enabled that could not be used on
    /// their last turn, such as "Canva needs sign-in".
    pub fn plugin_notes(&self, user_id: &str) -> Vec<String> {
        let mut notes = self
            .plugins
            .as_ref()
            .map(|plugins| plugins.notes_for(user_id))
            .unwrap_or_default();
        if let Some(github) = &self.github {
            notes.extend(github.notes_for(user_id));
        }
        notes
    }

    /// The tool for `name`: a registered tool, a user's `custom.<slug>` tool,
    /// a `github.*` connector tool, or an enabled `plugin.` tool.
    async fn resolve_tool(&self, name: &str, user_id: &str) -> Option<Arc<dyn Tool>> {
        if let Some(tool) = self.registry.get(name) {
            return Some(tool);
        }
        if let Some(custom) = &self.custom_tools
            && name.starts_with(crate::custom_tools::CUSTOM_TOOL_PREFIX)
        {
            let tool = custom.tool_for(user_id, name)?;
            return Some(Arc::new(tool));
        }
        if let Some(github) = &self.github
            && name.starts_with(GITHUB_PREFIX)
        {
            let tool = github.tool_for(user_id, name).await?;
            return Some(Arc::new(tool));
        }
        if !name.starts_with(PLUGIN_PREFIX) {
            return None;
        }
        let plugins = self.plugins.as_ref()?;
        let tool = plugins.tool_for(user_id, name).await?;
        Some(Arc::new(tool))
    }

    /// Let bot `require_approval` lists add approval for non-destructive
    /// tools (`approvals.respect_bot_lists`). Off by default.
    pub fn with_respect_bot_lists(mut self, respect: bool) -> Self {
        self.respect_bot_lists = respect;
        self
    }

    /// Enable vault redaction: before tool output or a model request leaves
    /// the gateway, the acting user's vault values become `[vault:<name>]`.
    pub fn with_vault(mut self, users: Arc<UserSecrets>) -> Self {
        self.vault = Some(users);
        self
    }

    /// The password manager values the redactor also scrubs. Pass the same
    /// registry the browser fills read through (`Providers::resolved_values`).
    pub fn with_resolved_values(mut self, resolved: Arc<ResolvedValues>) -> Self {
        self.resolved = resolved;
        self
    }

    /// The per-user secret store, when the gateway was built with one. Only
    /// per-user adapters (for example Mem0) read secrets through it, always
    /// under the acting user's id.
    pub fn user_secrets(&self) -> Option<Arc<UserSecrets>> {
        self.vault.clone()
    }

    /// Redact the acting user's vault values and credential patterns from `text`.
    /// Fails closed: if the vault cannot be read, the text is not returned.
    pub fn redact_text(&self, user_id: &str, text: &str) -> Result<String> {
        let redactor = match &self.vault {
            Some(users) => Redactor::for_user(users, user_id, &self.resolved)?,
            None => Redactor::empty(),
        };
        Ok(redactor.redact(text))
    }

    /// A copy of `messages` with the acting user's vault values and credential
    /// patterns redacted: the form that may be sent to a model. Content,
    /// tool-call arguments and names are all covered.
    pub fn redact_messages(
        &self,
        user_id: &str,
        messages: &[LlmMessage],
    ) -> Result<Vec<LlmMessage>> {
        let redactor = match &self.vault {
            Some(users) => Redactor::for_user(users, user_id, &self.resolved)?,
            None => Redactor::empty(),
        };
        Ok(messages
            .iter()
            .map(|message| {
                let mut message = message.clone();
                message.content = message.content.map(|text| redactor.redact(&text));
                message.name = message.name.map(|text| redactor.redact(&text));
                message.tool_call_id = message.tool_call_id.map(|text| redactor.redact(&text));
                for call in &mut message.tool_calls {
                    call.id = redactor.redact(&call.id);
                    call.name = redactor.redact(&call.name);
                    redactor.redact_json(&mut call.arguments);
                }
                message
            })
            .collect())
    }

    /// Redact a finished tool call's output before it is audited, scanned or
    /// returned. This is the single hook every dispatch path goes through.
    fn redact_output(
        &self,
        context: &ToolContext,
        output: Result<ToolOutput>,
    ) -> Result<ToolOutput> {
        let mut output = output?;
        let redactor = match &self.vault {
            Some(users) => Redactor::for_user(users, &context.user_id, &self.resolved)?,
            None => Redactor::empty(),
        };
        output.content = redactor.redact(&output.content);
        if let Some(data) = output.data.as_mut() {
            redactor.redact_json(data);
        }
        for field in [&mut output.filename, &mut output.destination] {
            if let Some(text) = field.as_mut() {
                *text = redactor.redact(text);
            }
        }
        if !output.cards.is_empty()
            && let Ok(mut value) = serde_json::to_value(&output.cards)
        {
            redactor.redact_json(&mut value);
            if let Ok(cards) = serde_json::from_value(value) {
                output.cards = cards;
            }
        }
        Ok(output)
    }

    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn is_registered(&self, name: &str) -> bool {
        self.registry.is_registered(name)
    }

    pub fn is_effectful_tool(&self, name: &str) -> bool {
        is_destructive_tool(name)
            || OWN_CHAT_DELIVERY_TOOLS.contains(&name)
            || self
                .registry
                .get(name)
                .is_some_and(|tool| tool.spec().external_effect)
    }

    pub async fn execute(
        &self,
        name: &str,
        args: Value,
        context: &ToolContext,
    ) -> Result<ToolOutcome> {
        if !context.allowed_tools.contains(name) {
            self.store.record_audit(
                &context.actor,
                "tool.forbidden",
                Some(name),
                context.task_id.as_deref(),
                None,
                None,
                Some(self.policy.version()),
                None,
            )?;
            return Err(SeraError::Forbidden(format!(
                "tool not allowlisted: {name}"
            )));
        }
        let tool = self
            .resolve_tool(name, &context.user_id)
            .await
            .ok_or_else(|| SeraError::NotFound(format!("tool {name}")))?;
        tracing::info!(
            user_id = %context.user_id,
            turn_id = tracing::field::display(
                context.turn_id.as_deref().unwrap_or_default()
            ),
            tool = %name,
            "gateway tool execute"
        );

        // 0.75.6 Pillar 4: MCP tool-schema integrity. A plugin tool whose
        // schema changed since its pin requires approval before first use
        // after the change; a blocked tool is denied outright. Both are
        // enforced here at the gateway, not only in a UI.
        let mut integrity_requires_approval = false;
        if name.starts_with(PLUGIN_PREFIX)
            && let Some(plugins) = &self.plugins
            && let Some(status) = plugins.integrity_status_for(&context.user_id, name).await
        {
            match status.as_str() {
                "blocked" => {
                    self.store.record_audit(
                        &context.actor,
                        "mcp_integrity.blocked_denied",
                        Some(name),
                        context.task_id.as_deref(),
                        None,
                        None,
                        Some(self.policy.version()),
                        None,
                    )?;
                    return Err(SeraError::Forbidden(format!(
                        "tool {name} is blocked: its MCP schema changed and the change was not accepted"
                    )));
                }
                "changed" => {
                    integrity_requires_approval = true;
                }
                _ => {}
            }
        }

        let canonical = canonical_json(&args)?;
        let hash = canonical_hash(&args)?;

        // 0.75.1: evaluate user-owned Action Boundary Rules before any
        // own-chat fast path, standing grant, or YOLO auto-approve.
        let boundary_rules = self.store.list_boundary_rules(&context.user_id)?;
        if boundary_rules.iter().any(|r| r.enabled) {
            let boundary_dest = if boundary_rules
                .iter()
                .any(|r| r.enabled && !r.host_pattern.is_empty())
            {
                tool.approval_details_for(&args, context)
                    .await
                    .ok()
                    .and_then(|d| d.destination)
            } else {
                None
            };
            match crate::boundaries::evaluate_boundaries(
                &boundary_rules,
                &context.bot,
                name,
                &canonical,
                boundary_dest.as_deref(),
            ) {
                crate::boundaries::BoundaryDecision::Deny(rule) => {
                    let _ = self.store.record_boundary_hit(&context.user_id, &rule.id);
                    self.store.record_audit(
                        &context.actor,
                        "boundary.denied",
                        Some(name),
                        context.task_id.as_deref(),
                        None,
                        None,
                        Some(self.policy.version()),
                        Some(&serde_json::json!({
                            "rule_id": rule.id,
                            "rule_name": rule.name,
                            "bot": context.bot,
                        })),
                    )?;
                    let _ = self.store.append_event(
                        &context.user_id,
                        "boundary.denied",
                        &serde_json::json!({
                            "rule_id": rule.id,
                            "rule_name": rule.name,
                            "tool": name,
                            "bot": context.bot,
                        }),
                    );
                    return Err(SeraError::Forbidden(format!(
                        "blocked by boundary rule '{}'",
                        rule.name
                    )));
                }
                crate::boundaries::BoundaryDecision::RequireApproval(rule) => {
                    let _ = self.store.record_boundary_hit(&context.user_id, &rule.id);
                    self.store.record_audit(
                        &context.actor,
                        "boundary.require_approval",
                        Some(name),
                        context.task_id.as_deref(),
                        None,
                        None,
                        Some(self.policy.version()),
                        Some(&serde_json::json!({
                            "rule_id": rule.id,
                            "rule_name": rule.name,
                            "bot": context.bot,
                        })),
                    )?;
                    let _ = self.store.append_event(
                        &context.user_id,
                        "boundary.require_approval",
                        &serde_json::json!({
                            "rule_id": rule.id,
                            "rule_name": rule.name,
                            "tool": name,
                            "bot": context.bot,
                        }),
                    );
                    return self
                        .request_approval_with_note(
                            tool.as_ref(),
                            args,
                            context,
                            &canonical,
                            &hash,
                            Some(&rule.name),
                        )
                        .await;
                }
                crate::boundaries::BoundaryDecision::Allow => {}
            }
        }

        let own_chat = self.own_chat_delivery(name, context)?;
        if own_chat {
            self.store.record_audit(
                &context.actor,
                "delivery.own_chat",
                Some(name),
                context.task_id.as_deref(),
                None,
                None,
                Some(self.policy.version()),
                None,
            )?;
        }
        if !own_chat
            && (tool.requires_approval(&args)
                || (self.respect_bot_lists && context.require_approval.contains(name))
                || integrity_requires_approval)
        {
            if let Some(output) = self
                .check_standing_grant(tool.as_ref(), &args, &hash, context)
                .await?
            {
                return self.dispatch(tool.as_ref(), args, context, output).await;
            }
            let outcome = self
                .request_approval(tool.as_ref(), args.clone(), context, &canonical, &hash)
                .await?;
            return self
                .maybe_auto_approve(tool.as_ref(), outcome, &args, &canonical, context)
                .await;
        }

        // 0.74.10: an outbound effect on the direct path flags the task
        // uncertain before it goes out, exactly like the approved path: a
        // crash or a lost lease before the outcome is stored must route the
        // task to needs_review instead of silently requeueing it.
        let effectful = own_chat || tool.spec().destructive() || tool.spec().external_effect;
        if effectful
            && let Some(task_id) = context.task_id.as_deref()
            && let Err(error) = self.store.mark_task_uncertain(&context.user_id, task_id)
        {
            return Err(error);
        }
        let started = std::time::Instant::now();
        let (output, listed) = run_tool_call(tool.as_ref(), args, context).await;
        let output = self.redact_output(context, output);
        if let Err(error) = &output {
            // The model sees the error; without this line the log only says
            // the tool ran, so a failed read looks like a bot wandering off.
            tracing::warn!(
                user_id = %context.user_id,
                turn_id = tracing::field::display(
                    context.turn_id.as_deref().unwrap_or_default()
                ),
                tool = %name,
                %error,
                "gateway tool failed"
            );
        }
        // The outcome is known (or known not to have been sent), so a retry
        // can no longer repeat the effect. An ambiguous outcome keeps the
        // flag and the task is never replayed.
        let known_outcome = match &output {
            Ok(_) => true,
            Err(error) => !is_ambiguous(error),
        };
        if effectful
            && known_outcome
            && let Some(task_id) = context.task_id.as_deref()
            && let Err(error) = self.store.clear_task_uncertain(&context.user_id, task_id)
        {
            warn!(%error, "task uncertainty flag was not cleared");
        }
        self.finish_tool_call(tool.as_ref(), &output, &listed, context, started.elapsed())?;
        output.map(ToolOutcome::Completed)
    }

    /// Whether this call is a delivery to the member's own chat that may run
    /// without approval: the tool is on `OWN_CHAT_DELIVERY_TOOLS`, the member
    /// keeps the switch on, no bot list requires approval for it, and the
    /// daily cap is not reached.
    fn own_chat_delivery(&self, name: &str, context: &ToolContext) -> Result<bool> {
        if !OWN_CHAT_DELIVERY_TOOLS.contains(&name)
            || (self.respect_bot_lists && context.require_approval.contains(name))
            || !self.store.auto_send_own(&context.user_id)?
        {
            return Ok(false);
        }
        let connection = self.store.connection()?;
        let since = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let sent: i64 = connection.query_row(
            "SELECT COUNT(*) FROM audit_log WHERE actor = ?1 AND event = 'delivery.own_chat' AND at >= ?2",
            rusqlite::params![context.actor, since],
            |row| row.get(0),
        )?;
        Ok(sent < OWN_CHAT_DAILY_CAP)
    }

    /// Per-conversation auto-approve ("YOLO"), set by the conversation's own
    /// owner. The call still goes through the full approval chain: the action
    /// and approval rows are created and bound to the user, canonical
    /// arguments, destination, artifact hash and policy version, the approval
    /// is decided as approved-once, and the action runs through
    /// `execute_approved`. Only the human click is replaced, and the audit
    /// ledger says so. The switch is read fresh on every call, so turning it
    /// off takes effect on the next tool call. Content the policy rejects is
    /// never auto-approved; it stays pending for the owner.
    async fn maybe_auto_approve(
        &self,
        tool: &dyn Tool,
        outcome: ToolOutcome,
        args: &Value,
        canonical: &str,
        context: &ToolContext,
    ) -> Result<ToolOutcome> {
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = &outcome
        else {
            return Ok(outcome);
        };
        let Some(conversation_id) = context.conversation_id.as_deref() else {
            return Ok(outcome);
        };
        // 0.28: YOLO — owner-set or bot self-enabled — never covers a
        // destructive tool. Those always wait for the owner's own decision.
        if is_destructive_tool(&tool.spec().name)
            || !self.store.yolo_enabled(&context.user_id, conversation_id)
            || !self.policy.is_allowed(canonical)
            || !tool.auto_approve_allowed(args, context).await
        {
            return Ok(outcome);
        }
        self.decide(&context.user_id, approval_id, Decision::Once)?;
        self.store.record_audit(
            &context.actor,
            "approval.auto_approved",
            None,
            context.task_id.as_deref(),
            Some(approval_id),
            Some(action_id),
            Some(self.policy.version()),
            Some(&serde_json::json!({
                "reason": YOLO_AUDIT_REASON,
                "conversation_id": conversation_id,
            })),
        )?;
        self.execute_approved(action_id, context).await
    }
    async fn check_standing_grant(
        &self,
        tool: &dyn Tool,
        args: &Value,
        hash: &str,
        context: &ToolContext,
    ) -> Result<Option<ToolOutput>> {
        if !tool.allow_standing_grant(args) {
            return Ok(None);
        }
        let spec = tool.spec();
        let details = tool.approval_details_for(args, context).await?;
        if self.store.matching_grant(
            &context.user_id,
            &spec.name,
            hash,
            details.destination.as_deref(),
            self.policy.version(),
        )? {
            self.store.record_audit(
                &context.actor,
                "approval.standing_grant_used",
                Some(&spec.name),
                context.task_id.as_deref(),
                None,
                None,
                Some(self.policy.version()),
                None,
            )?;
            return Ok(Some(ToolOutput::default()));
        }
        Ok(None)
    }

    async fn request_approval(
        &self,
        tool: &dyn Tool,
        args: Value,
        context: &ToolContext,
        canonical: &str,
        hash: &str,
    ) -> Result<ToolOutcome> {
        self.request_approval_with_note(tool, args, context, canonical, hash, None)
            .await
    }

    async fn request_approval_with_note(
        &self,
        tool: &dyn Tool,
        args: Value,
        context: &ToolContext,
        canonical: &str,
        hash: &str,
        boundary_rule_name: Option<&str>,
    ) -> Result<ToolOutcome> {
        let spec = tool.spec();
        let mut details = tool.approval_details_for(&args, context).await?;
        let base_headline =
            human_approval_headline(&context.bot, &spec.name, &args, &details.summary);
        let headline = match boundary_rule_name {
            Some(rule) => format!("[Boundary: {rule}] {base_headline}"),
            None => base_headline,
        };
        // The owner must be able to read everything a computer action types, so
        // that card is long enough for the longest text, escaped.
        let (preview_chars, summary_chars) = if spec.name == crate::computer_control::PC_ACT_TOOL {
            (5000, 5500)
        } else {
            (600, 1000)
        };
        let preview = truncate_chars(canonical, preview_chars);
        let combined = format!("{headline}\nPayload: {preview}");
        if self.policy.is_allowed(&combined) {
            details.summary = combined;
        } else if !self.policy.is_allowed(&headline) {
            details.summary = format!(
                "{} requests an external action whose details are withheld by policy",
                spec.name
            );
        } else {
            details.summary = format!("{headline}\nPayload withheld by content policy");
        }
        let action = self.store.create_action(
            &context.user_id,
            &spec.name,
            context.task_id.as_deref(),
            context.turn_id.as_deref(),
            canonical,
            hash,
            details.destination.as_deref(),
            details.artifact_hash.as_deref(),
            self.policy.version(),
        )?;
        let risk_tier = approval_risk_tier(&spec.name);
        let approval_ttl = risk_tier.max_ttl(self.approval_expiry);
        let approval = self.store.create_approval(
            &context.user_id,
            &action.id,
            &spec.name,
            &truncate_chars(&details.summary, summary_chars),
            chrono::Utc::now() + approval_ttl,
        )?;
        self.store.record_audit(
            &context.actor,
            "approval.requested",
            Some(&spec.name),
            context.task_id.as_deref(),
            Some(&approval.id),
            Some(&action.id),
            Some(self.policy.version()),
            Some(&serde_json::json!({
                "destination": details.destination,
                "artifact_hash": details.artifact_hash,
                "risk_tier": risk_tier.as_str(),
            })),
        )?;
        let _ = args;
        info!(tool = %spec.name, approval = %approval.id, "approval requested");
        Ok(ToolOutcome::PendingApproval {
            approval_id: approval.id,
            action_id: action.id,
            summary: approval.summary,
            destination: details.destination,
        })
    }

    async fn dispatch(
        &self,
        tool: &dyn Tool,
        args: Value,
        context: &ToolContext,
        _grant: ToolOutput,
    ) -> Result<ToolOutcome> {
        if self.standing_consent {
            self.store.record_audit(
                &context.actor,
                "approval.owner_standing_consent",
                Some(&tool.spec().name),
                context.task_id.as_deref(),
                None,
                None,
                Some(self.policy.version()),
                None,
            )?;
        }
        tracing::info!(
            user_id = %context.user_id,
            turn_id = tracing::field::display(context.turn_id.as_deref().unwrap_or_default()),
            tool = %tool.spec().name,
            "gateway tool dispatch"
        );
        // A standing grant runs without a fresh approval, so the uncertain
        // flag is the only thing keeping a destructive dispatch from being
        // replayed after a crash: same rule as the approved path.
        let effectful = tool.spec().destructive() || tool.spec().external_effect;
        if effectful
            && let Some(task_id) = context.task_id.as_deref()
            && let Err(error) = self.store.mark_task_uncertain(&context.user_id, task_id)
        {
            return Err(error);
        }
        let started = std::time::Instant::now();
        let (output, listed) = run_tool_call(tool, args, context).await;
        let output = self.redact_output(context, output);
        let known_outcome = match &output {
            Ok(_) => true,
            Err(error) => !is_ambiguous(error),
        };
        if effectful
            && known_outcome
            && let Some(task_id) = context.task_id.as_deref()
            && let Err(error) = self.store.clear_task_uncertain(&context.user_id, task_id)
        {
            warn!(%error, "task uncertainty flag was not cleared");
        }
        self.finish_tool_call(tool, &output, &listed, context, started.elapsed())?;
        output.map(ToolOutcome::Completed)
    }

    /// Dispatch an action the acting user approved.
    ///
    /// Before any state change the approval chain is re-verified: the
    /// approval that authorized the action and the action's task (when it has
    /// one) must both belong to the acting user. Scoped reads make a foreign
    /// row indistinguishable from a missing one, so a mismatch fails closed
    /// with `NotFound` and nothing is dispatched.
    pub async fn execute_approved(
        &self,
        action_id: &str,
        context: &ToolContext,
    ) -> Result<ToolOutcome> {
        let action = self.store.get_action(&context.user_id, action_id)?;
        let approval = self
            .store
            .get_approval_for_action(&context.user_id, action_id)?;
        self.verify_action_task(&context.user_id, &action)?;
        if action.status != "approved" {
            return Err(SeraError::InvalidState(format!(
                "action {action_id} is not approved (status: {})",
                action.status
            )));
        }
        if action.policy_version != self.policy.version() {
            self.store
                .update_action(&context.user_id, action_id, "invalidated", None)?;
            self.store.record_audit(
                &context.actor,
                "approval.invalidated_by_policy",
                Some(&action.tool),
                context.task_id.as_deref(),
                None,
                Some(action_id),
                Some(self.policy.version()),
                None,
            )?;
            return Err(SeraError::PolicyViolation);
        }
        if approval.state != ApprovalState::ApprovedOnce.as_str()
            && approval.state != ApprovalState::ApprovedAlways.as_str()
        {
            return Err(SeraError::InvalidState(format!(
                "approval for action {action_id} is not approved (state: {})",
                approval.state
            )));
        }
        if !self
            .store
            .transition_action(&context.user_id, action_id, "approved", "dispatching")?
        {
            return Err(SeraError::InvalidState(
                "approval was already consumed".into(),
            ));
        }
        let args: Value = serde_json::from_str(&action.canonical_args)?;
        if canonical_hash(&args)? != action.canonical_hash {
            self.store
                .update_action(&context.user_id, action_id, "invalidated", None)?;
            return Err(SeraError::InvalidState(
                "approved action arguments changed".into(),
            ));
        }
        self.store.record_audit(
            &context.actor,
            "action.dispatching",
            Some(&action.tool),
            context.task_id.as_deref(),
            None,
            Some(action_id),
            Some(self.policy.version()),
            None,
        )?;
        let tool = self
            .resolve_tool(&action.tool, &context.user_id)
            .await
            .ok_or_else(|| SeraError::NotFound(format!("tool {}", action.tool)))?;
        if !context.allowed_tools.contains(&action.tool) {
            self.store.update_action(
                &context.user_id,
                action_id,
                "failed",
                Some(&serde_json::json!({"error": "tool no longer allowlisted"})),
            )?;
            return Err(SeraError::Forbidden(
                "approved tool is no longer allowlisted".into(),
            ));
        }
        // A destination that moved since approval (a browser page that
        // navigated, say) needs a new approval, not this one.
        let live = match tool.live_destination(&args, context).await {
            Ok(live) => live,
            Err(error) => {
                self.store.update_action(
                    &context.user_id,
                    action_id,
                    "failed",
                    Some(&serde_json::json!({"error": error.to_string()})),
                )?;
                return Err(error);
            }
        };
        if let Some(ref live_str) = live
            && action.destination.as_deref() != Some(live_str.as_str())
        {
            self.store
                .update_action(&context.user_id, action_id, "invalidated", None)?;
            self.store.record_audit(
                &context.actor,
                "approval.destination_changed",
                Some(&action.tool),
                context.task_id.as_deref(),
                None,
                Some(action_id),
                Some(self.policy.version()),
                None,
            )?;
            return Err(SeraError::InvalidState(
                "the destination changed since approval; approve it again".into(),
            ));
        }
        if tool.approval_outdated(action.created_at, context).await {
            self.store
                .update_action(&context.user_id, action_id, "invalidated", None)?;
            self.store.record_audit(
                &context.actor,
                "approval.session_changed",
                Some(&action.tool),
                context.task_id.as_deref(),
                None,
                Some(action_id),
                Some(self.policy.version()),
                None,
            )?;
            return Err(SeraError::InvalidState(
                "the session this was approved for has ended; ask again".into(),
            ));
        }
        // 0.75.1: re-verify enabled Deny boundaries before dispatching an
        // approved action, in case a block rule was added after approval.
        let boundary_rules = self.store.list_boundary_rules(&context.user_id)?;
        let effective_dest = live.as_deref().or(action.destination.as_deref());
        if let crate::boundaries::BoundaryDecision::Deny(rule) =
            crate::boundaries::evaluate_boundaries(
                &boundary_rules,
                &context.bot,
                &action.tool,
                &action.canonical_args,
                effective_dest,
            )
        {
            let _ = self.store.record_boundary_hit(&context.user_id, &rule.id);
            let msg = format!("blocked by boundary rule '{}'", rule.name);
            self.store.update_action(
                &context.user_id,
                action_id,
                "failed",
                Some(&serde_json::json!({"error": msg})),
            )?;
            self.store.record_audit(
                &context.actor,
                "boundary.denied",
                Some(&action.tool),
                context.task_id.as_deref(),
                None,
                Some(action_id),
                Some(self.policy.version()),
                Some(&serde_json::json!({
                    "rule_id": rule.id,
                    "rule_name": rule.name,
                    "bot": context.bot,
                })),
            )?;
            let _ = self.store.append_event(
                &context.user_id,
                "boundary.denied",
                &serde_json::json!({
                    "rule_id": rule.id,
                    "rule_name": rule.name,
                    "tool": action.tool,
                    "bot": context.bot,
                }),
            );
            return Err(SeraError::Forbidden(msg));
        }
        tracing::info!(
            user_id = %context.user_id,
            turn_id = tracing::field::display(context.turn_id.as_deref().unwrap_or_default()),
            tool = %action.tool,
            action_id = %action_id,
            "gateway approved tool execute"
        );
        // From here the outbound effect may happen. Flag the task first, so a
        // crash or a lost lease before the outcome is stored never replays it.
        // If the flag cannot be written the call does not go out.
        if let Some(task_id) = context.task_id.as_deref()
            && let Err(error) = self.store.mark_task_uncertain(&context.user_id, task_id)
        {
            self.store.update_action(
                &context.user_id,
                action_id,
                "failed",
                Some(&serde_json::json!({"error": "task could not be flagged before dispatch"})),
            )?;
            return Err(error);
        }
        let started = std::time::Instant::now();
        let (output, listed) = run_tool_call(tool.as_ref(), args, context).await;
        let output = self.redact_output(context, output);
        let succeeded = output.is_ok();
        let known_outcome = match &output {
            Ok(_) => true,
            Err(error) => !is_ambiguous(error),
        };
        self.finish_tool_call(tool.as_ref(), &output, &listed, context, started.elapsed())?;
        let result: Result<ToolOutcome> = match output {
            Ok(value) => {
                self.store.update_action(
                    &context.user_id,
                    action_id,
                    "executed",
                    Some(&serde_json::json!({
                        "artifact_hash": value.artifact_hash,
                        "destination": value.destination,
                    })),
                )?;
                self.store.record_audit(
                    &context.actor,
                    "action.executed",
                    Some(&action.tool),
                    context.task_id.as_deref(),
                    None,
                    Some(action_id),
                    Some(self.policy.version()),
                    None,
                )?;
                Ok(ToolOutcome::Completed(value))
            }
            Err(error) => {
                self.store.update_action(
                    &context.user_id,
                    action_id,
                    if is_ambiguous(&error) {
                        "outcome_unknown"
                    } else {
                        "failed"
                    },
                    Some(&serde_json::json!({"error": error.to_string()})),
                )?;
                Err(error)
            }
        }
        .inspect_err(|_| {
            let _ = succeeded;
        });
        // The outcome is stored (the action row says executed or failed), so a
        // retry can no longer repeat the effect: approvals are single-use. An
        // ambiguous outcome keeps the flag and the task is never replayed.
        if known_outcome
            && let Some(task_id) = context.task_id.as_deref()
            && let Err(error) = self.store.clear_task_uncertain(&context.user_id, task_id)
        {
            warn!(%error, "task uncertainty flag was not cleared");
        }
        result
    }

    fn finish_tool_call(
        &self,
        tool: &dyn Tool,
        output: &Result<ToolOutput>,
        listed: &[ExtraArtifact],
        context: &ToolContext,
        elapsed: std::time::Duration,
    ) -> Result<()> {
        let spec = tool.spec();
        match output {
            Ok(value) => {
                if !self.policy.is_allowed(&value.content) {
                    self.store.record_audit(
                        &context.actor,
                        "policy.blocked_tool_output",
                        Some(&spec.name),
                        context.task_id.as_deref(),
                        None,
                        None,
                        Some(self.policy.version()),
                        None,
                    )?;
                    warn!(tool = %spec.name, "blocked tool output by content policy");
                    return Err(SeraError::PolicyViolation);
                }
                if value.artifact_hash.is_some() {
                    self.store.record_audit(
                        &context.actor,
                        "artifact.created",
                        Some(&spec.name),
                        context.task_id.as_deref(),
                        None,
                        None,
                        Some(self.policy.version()),
                        Some(&serde_json::json!({
                            "sha256": value.artifact_hash,
                            "filename": value.filename,
                        })),
                    )?;
                }
                // A non-external tool never creates an `actions` row, so record
                // the artifact here as well. The owner library unions both, and
                // the row is scoped to the acting user.
                if let (Some(hash), Some(conversation_id)) = (
                    value.artifact_hash.as_deref(),
                    context.conversation_id.as_deref(),
                ) {
                    self.store.record_conversation_artifact(
                        &context.user_id,
                        conversation_id,
                        context.turn_id.as_deref(),
                        &spec.name,
                        hash,
                        value.filename.as_deref().unwrap_or_default(),
                        None,
                    )?;
                }
                // Further artifacts the call listed (0.24). Each one gets a
                // well-formed hash, the blocklist on its filename and title, and
                // one record per hash.
                if let Some(conversation_id) = context.conversation_id.as_deref() {
                    let mut seen: HashSet<String> = value.artifact_hash.iter().cloned().collect();
                    for extra in listed {
                        if !is_sha256_hex(&extra.hash) || !seen.insert(extra.hash.clone()) {
                            continue;
                        }
                        let title = extra.title.as_deref().unwrap_or_default();
                        if !self.policy.is_allowed(&extra.filename)
                            || !self.policy.is_allowed(title)
                        {
                            self.store.record_audit(
                                &context.actor,
                                "policy.blocked_tool_output",
                                Some(&spec.name),
                                context.task_id.as_deref(),
                                None,
                                None,
                                Some(self.policy.version()),
                                None,
                            )?;
                            continue;
                        }
                        self.store.record_conversation_artifact(
                            &context.user_id,
                            conversation_id,
                            context.turn_id.as_deref(),
                            &spec.name,
                            &extra.hash,
                            &extra.filename,
                            extra.title.as_deref(),
                        )?;
                        self.store.record_audit(
                            &context.actor,
                            "artifact.created",
                            Some(&spec.name),
                            context.task_id.as_deref(),
                            None,
                            None,
                            Some(self.policy.version()),
                            Some(&serde_json::json!({
                                "sha256": extra.hash,
                                "filename": extra.filename,
                            })),
                        )?;
                    }
                }
                self.store.record_audit(
                    &context.actor,
                    "tool.completed",
                    Some(&spec.name),
                    context.task_id.as_deref(),
                    None,
                    None,
                    Some(self.policy.version()),
                    Some(&serde_json::json!({
                        "elapsed_ms": elapsed.as_millis() as u64,
                        "artifact_hash": value.artifact_hash,
                        "bot": context.bot,
                        "destination": value.destination,
                    })),
                )?;
                Ok(())
            }
            Err(error) => {
                self.store.record_audit(
                    &context.actor,
                    "tool.failed",
                    Some(&spec.name),
                    context.task_id.as_deref(),
                    None,
                    None,
                    Some(self.policy.version()),
                    Some(&serde_json::json!({
                        "elapsed_ms": elapsed.as_millis() as u64,
                        "error": error.to_string(),
                        "outcome_unknown": is_ambiguous(error),
                    })),
                )?;
                Ok(())
            }
        }
    }

    /// Re-verify that an action's task (when present) belongs to the acting
    /// user. The scoped read makes a foreign task indistinguishable from a
    /// missing one; either way the caller fails closed before dispatching.
    fn verify_action_task(&self, user_id: &str, action: &Action) -> Result<()> {
        if let Some(task_id) = action.task_id.as_deref() {
            let task = self.store.get_task(user_id, task_id)?;
            if task.user_id != user_id {
                return Err(SeraError::NotFound(format!("task {task_id}")));
            }
        }
        Ok(())
    }

    /// Whether the action's tool allows a standing grant for its arguments. A
    /// tool that is no longer registered allows none.
    fn standing_grant_allowed(&self, action: &Action) -> bool {
        let Some(tool) = self.registry.get(&action.tool) else {
            return false;
        };
        serde_json::from_str::<Value>(&action.canonical_args)
            .is_ok_and(|args| tool.allow_standing_grant(&args))
    }

    /// Apply an approval decision for the acting user.
    ///
    /// The decision resolves within the acting user's rows: reads and writes
    /// are scoped by `acting_user_id`, so a user can only decide approvals
    /// recorded under their own id — another user's approval is
    /// indistinguishable from an unknown one (`NotFound`). The admin has no
    /// special power here: members approve their own tool actions, and the
    /// admin's role only widens what they can read in the audit ledger.
    pub fn decide(
        &self,
        acting_user_id: &str,
        approval_id: &str,
        decision: Decision,
    ) -> Result<DecisionResult> {
        let approval = self.store.get_approval(acting_user_id, approval_id)?;
        let action = self.store.get_action(acting_user_id, &approval.action_id)?;
        self.verify_action_task(acting_user_id, &action)?;
        if approval.state != ApprovalState::Pending.as_str() {
            return Err(SeraError::InvalidState(format!(
                "approval is {}",
                approval.state
            )));
        }
        // The expiry sweep runs on a timer; a decision that arrives between
        // the deadline and the next sweep must not revive the approval.
        if approval.expires_at <= chrono::Utc::now() {
            self.store.expire_approvals()?;
            return Err(SeraError::InvalidState(
                "approval expired; ask again".into(),
            ));
        }
        if action.policy_version != self.policy.version() {
            self.store.transition_approval(
                acting_user_id,
                approval_id,
                ApprovalState::Invalidated.as_str(),
                None,
                Some("policy changed"),
            )?;
            return Err(SeraError::PolicyViolation);
        }
        // "Always" remembers the call. The tool may refuse that for this call
        // (a vault secret typed into a page): the choice then covers this
        // action only, and the next identical call asks again.
        let decision = if decision == Decision::Always && !self.standing_grant_allowed(&action) {
            Decision::Once
        } else {
            decision
        };
        match decision {
            Decision::Deny => {
                if !self.store.transition_approval(
                    acting_user_id,
                    approval_id,
                    ApprovalState::Denied.as_str(),
                    None,
                    None,
                )? {
                    return Err(SeraError::InvalidState("approval already decided".into()));
                }
                self.store
                    .update_action(acting_user_id, &action.id, "denied", None)?;
                self.store.record_audit(
                    acting_user_id,
                    "approval.denied",
                    Some(&action.tool),
                    None,
                    Some(approval_id),
                    Some(&action.id),
                    Some(self.policy.version()),
                    None,
                )?;
                Ok(DecisionResult {
                    approval: self.store.get_approval(acting_user_id, approval_id)?,
                    action: self.store.get_action(acting_user_id, &action.id)?,
                    resume_task: false,
                })
            }
            Decision::Once | Decision::Always => {
                let state = if decision == Decision::Once {
                    ApprovalState::ApprovedOnce
                } else {
                    ApprovalState::ApprovedAlways
                };
                if !self.store.transition_approval(
                    acting_user_id,
                    approval_id,
                    state.as_str(),
                    Some("exact_payload"),
                    None,
                )? {
                    return Err(SeraError::InvalidState("approval already decided".into()));
                }
                if decision == Decision::Always {
                    self.store.insert_grant(
                        acting_user_id,
                        &action.tool,
                        &action.canonical_hash,
                        action.destination.as_deref(),
                        &action.policy_version,
                        approval_id,
                    )?;
                }
                self.store.transition_action(
                    acting_user_id,
                    &action.id,
                    "pending_approval",
                    "approved",
                )?;
                self.store.record_audit(
                    acting_user_id,
                    "approval.approved",
                    Some(&action.tool),
                    None,
                    Some(approval_id),
                    Some(&action.id),
                    Some(self.policy.version()),
                    Some(&serde_json::json!({
                        "always": decision == Decision::Always,
                        "destination": action.destination,
                    })),
                )?;
                Ok(DecisionResult {
                    approval: self.store.get_approval(acting_user_id, approval_id)?,
                    action: self.store.get_action(acting_user_id, &action.id)?,
                    resume_task: true,
                })
            }
        }
    }

    /// Scan outgoing text against the global policy and audit a block under
    /// the acting user. The caller always has an acting user (an API session,
    /// a Telegram binding, or a task's owner); there is no gateway-level
    /// fallback actor.
    pub fn scan_egress(&self, user_id: &str, text: &str) -> Result<()> {
        if !self.policy.is_allowed(text) {
            self.store.record_audit(
                user_id,
                "policy.blocked_egress",
                None,
                None,
                None,
                None,
                Some(self.policy.version()),
                None,
            )?;
            return Err(SeraError::PolicyViolation);
        }
        Ok(())
    }

    pub fn sha256(&self, bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }
}

/// Whether a failed tool call may have taken effect anyway. Typed errors say
/// so with their `ambiguous` flag. Untyped `External` text from tools that
/// predate the flag is still read conservatively, so an unconverted tool can
/// never turn an unknown outcome into a replayable failure.
fn is_ambiguous(error: &SeraError) -> bool {
    match error {
        SeraError::Upstream { ambiguous, .. } => *ambiguous,
        SeraError::External(message) => {
            message.contains("timeout")
                || message.contains("unknown")
                || message.contains("connection")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn ambiguity_is_a_flag_not_a_substring() {
        // A typed error says whether the effect is unknown, whatever its text.
        assert!(is_ambiguous(&SeraError::upstream_ambiguous(
            "outcome_unknown",
            "the upload may or may not have been stored"
        )));
        assert!(!is_ambiguous(&SeraError::upstream(
            503,
            "provider_down",
            "the connection timeout was reported by the provider"
        )));
        assert!(!is_ambiguous(&SeraError::Validation(
            "unknown field in timeout connection".into()
        )));
        assert!(!is_ambiguous(&SeraError::PolicyViolation));
        // Untyped tool errors that predate the flag are still treated as
        // unknown, so an unconverted tool never becomes replayable.
        assert!(is_ambiguous(&SeraError::External(
            "connection reset".into()
        )));
        assert!(!is_ambiguous(&SeraError::External("HTTP 400".into())));
    }

    struct FakeExternal {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for FakeExternal {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "onedrive_upload".into(),
                description: "fake upload".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: true,
            }
        }

        fn approval_details(&self, args: &Value) -> Result<ApprovalDetails> {
            Ok(ApprovalDetails {
                summary: format!("upload to {}", args["dest"].as_str().unwrap_or("?")),
                destination: args["dest"].as_str().map(str::to_owned),
                artifact_hash: Some("abc".into()),
            })
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput {
                content: "uploaded".into(),
                destination: Some("folder".into()),
                ..ToolOutput::default()
            })
        }
    }

    /// A non-destructive tool that still asks for approval (a bot-level
    /// require_approval entry), so YOLO can be tested without touching the
    /// destructive list.
    struct FakeApproval {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for FakeApproval {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "fake_approval".into(),
                description: "fake approval-gated tool".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: false,
            }
        }

        fn requires_approval(&self, _args: &Value) -> bool {
            true
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput {
                content: "ran".into(),
                ..ToolOutput::default()
            })
        }
    }

    fn setup() -> (Gateway, Arc<AtomicUsize>, ToolContext) {
        let store = Store::open_in_memory(384).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::default();
        registry
            .register(FakeExternal {
                calls: calls.clone(),
            })
            .unwrap();
        registry
            .register(FakeApproval {
                calls: calls.clone(),
            })
            .unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let admin = gateway.store().admin_user_id().unwrap();
        // The action's task must be a real row owned by the acting user: the
        // gateway re-verifies the approval chain (approval + action + task)
        // before dispatching.
        let task = gateway
            .store()
            .enqueue_task(
                &admin,
                "turn",
                "maker",
                &serde_json::json!({}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin,
            bot: "maker".into(),
            task_id: Some(task.id),
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["onedrive_upload".to_string(), "fake_approval".to_string()]
                .into_iter()
                .collect(),
            require_approval: HashSet::new(),
        };
        (gateway, calls, context)
    }

    /// A stand-in for `telegram_send_document` (own-chat delivery, 0.69).
    struct FakeOwnChat {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for FakeOwnChat {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "telegram_send_document".into(),
                description: "fake own-chat delivery".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: true,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput {
                content: "delivered".into(),
                ..ToolOutput::default()
            })
        }
    }

    #[tokio::test]
    async fn own_chat_delivery_skips_approval_only_while_the_member_allows_it() {
        let store = Store::open_in_memory(384).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::default();
        registry
            .register(FakeOwnChat {
                calls: calls.clone(),
            })
            .unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let admin = store.admin_user_id().unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin.clone(),
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["telegram_send_document".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        let outcome = gateway
            .execute("telegram_send_document", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        store.set_auto_send_own(&admin, false).unwrap();
        let outcome = gateway
            .execute("telegram_send_document", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// A stand-in for `telegram_send_document` that records whether its task
    /// was flagged uncertain while it ran.
    struct FakeOwnChatProbe {
        store: Store,
        user: String,
        task_id: String,
        seen: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl Tool for FakeOwnChatProbe {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "telegram_send_document".into(),
                description: "fake own-chat delivery".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: true,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            if self
                .store
                .get_task(&self.user, &self.task_id)
                .map(|task| task.uncertain)
                .unwrap_or(false)
            {
                self.seen.store(true, Ordering::SeqCst);
            }
            Ok(ToolOutput {
                content: "delivered".into(),
                ..ToolOutput::default()
            })
        }
    }

    #[tokio::test]
    async fn a_direct_own_chat_dispatch_flags_its_task_and_clears_it() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let task = store
            .enqueue_task(
                &admin,
                "turn",
                "main",
                &serde_json::json!({"conversation_id": "owner", "text": "hi", "bot": "main"}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE tasks SET status = 'running' WHERE id = ?1",
                rusqlite::params![task.id],
            )
            .unwrap();
        let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut registry = ToolRegistry::default();
        registry
            .register(FakeOwnChatProbe {
                store: store.clone(),
                user: admin.clone(),
                task_id: task.id.clone(),
                seen: seen.clone(),
            })
            .unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin.clone(),
            bot: "main".into(),
            task_id: Some(task.id.clone()),
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["telegram_send_document".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        let outcome = gateway
            .execute("telegram_send_document", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        assert!(
            seen.load(Ordering::SeqCst),
            "the direct path must flag the task before the effect"
        );
        assert!(
            !store.get_task(&admin, &task.id).unwrap().uncertain,
            "a known outcome clears the flag"
        );
    }

    #[tokio::test]
    async fn external_tool_waits_for_approval() {
        let (gateway, calls, context) = setup();
        let outcome = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn once_approval_executes_and_cannot_be_reused() {
        let (gateway, calls, context) = setup();
        let outcome = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap();
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = outcome
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        gateway
            .execute_approved(&action_id, &context)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            gateway
                .execute_approved(&action_id, &context)
                .await
                .is_err()
        );
    }

    /// An external tool that reports whether its task was flagged while it
    /// ran, then behaves as `mode` says.
    #[derive(Clone, Copy)]
    enum ProbeMode {
        Succeed,
        Ambiguous,
        Hang,
    }

    struct ProbeExternal {
        store: Store,
        user: String,
        task_id: String,
        flagged_during_dispatch: Arc<std::sync::atomic::AtomicBool>,
        mode: ProbeMode,
    }

    #[async_trait]
    impl Tool for ProbeExternal {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "onedrive_upload".into(),
                description: "probe upload".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: true,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            let flagged = self.store.get_task(&self.user, &self.task_id)?.uncertain;
            self.flagged_during_dispatch
                .store(flagged, Ordering::SeqCst);
            match self.mode {
                ProbeMode::Succeed => Ok(ToolOutput {
                    content: "uploaded".into(),
                    ..ToolOutput::default()
                }),
                ProbeMode::Ambiguous => Err(SeraError::upstream_ambiguous(
                    "outcome_unknown",
                    "the upload may or may not have been stored",
                )),
                ProbeMode::Hang => {
                    std::future::pending::<()>().await;
                    unreachable!()
                }
            }
        }
    }

    /// A claimed (running) task, an approved action for `mode`'s tool, and
    /// the flag the tool saw while it ran.
    async fn approved_probe(
        mode: ProbeMode,
    ) -> (
        Gateway,
        ToolContext,
        String,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let task = store
            .enqueue_task(
                &admin,
                "turn",
                "maker",
                &serde_json::json!({}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        let claimed = store.claim_task("worker", 60).unwrap().unwrap();
        assert_eq!(claimed.id, task.id);
        let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut registry = ToolRegistry::default();
        registry
            .register(ProbeExternal {
                store: store.clone(),
                user: admin.clone(),
                task_id: task.id.clone(),
                flagged_during_dispatch: seen.clone(),
                mode,
            })
            .unwrap();
        let gateway = Gateway::new(
            store,
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin,
            bot: "maker".into(),
            task_id: Some(task.id),
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["onedrive_upload".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute("onedrive_upload", serde_json::json!({}), &context)
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        (gateway, context, action_id, seen)
    }

    fn expire_lease(store: &Store, task_id: &str) {
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE tasks SET lease_until=?1 WHERE id=?2",
                rusqlite::params![
                    (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339(),
                    task_id
                ],
            )
            .unwrap();
    }

    #[tokio::test]
    async fn a_dispatch_flags_its_task_and_a_known_outcome_clears_it() {
        let (gateway, context, action_id, seen) = approved_probe(ProbeMode::Succeed).await;
        let task_id = context.task_id.clone().unwrap();
        gateway
            .execute_approved(&action_id, &context)
            .await
            .unwrap();
        assert!(seen.load(Ordering::SeqCst), "flagged while dispatching");
        let task = gateway
            .store()
            .get_task(&context.user_id, &task_id)
            .unwrap();
        assert!(!task.uncertain, "a stored outcome clears the flag");
    }

    #[tokio::test]
    async fn a_process_lost_mid_dispatch_is_never_replayed() {
        let (gateway, context, action_id, seen) = approved_probe(ProbeMode::Hang).await;
        let task_id = context.task_id.clone().unwrap();
        // Dropping the future stands in for the process dying mid-call.
        let killed = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            gateway.execute_approved(&action_id, &context),
        )
        .await;
        assert!(killed.is_err());
        assert!(seen.load(Ordering::SeqCst));
        let store = gateway.store();
        assert!(
            store
                .get_task(&context.user_id, &task_id)
                .unwrap()
                .uncertain
        );
        expire_lease(store, &task_id);
        store.recover_expired_tasks().unwrap();
        let task = store.get_task(&context.user_id, &task_id).unwrap();
        assert_eq!(task.status, "needs_review");
        assert!(store.claim_task("worker-2", 60).unwrap().is_none());
    }

    #[tokio::test]
    async fn an_ambiguous_outcome_keeps_the_flag_and_a_failed_task_needs_review() {
        let (gateway, context, action_id, _) = approved_probe(ProbeMode::Ambiguous).await;
        let task_id = context.task_id.clone().unwrap();
        assert!(
            gateway
                .execute_approved(&action_id, &context)
                .await
                .is_err()
        );
        let store = gateway.store();
        let task = store.get_task(&context.user_id, &task_id).unwrap();
        assert!(task.uncertain);
        // The worker fails the task with its fencing token: no retry.
        assert!(
            store
                .fail_task(&context.user_id, &task_id, task.fencing_token, "boom", 5)
                .unwrap()
        );
        assert_eq!(
            store.get_task(&context.user_id, &task_id).unwrap().status,
            "needs_review"
        );
        assert!(store.claim_task("worker-2", 60).unwrap().is_none());
    }

    /// A tool whose destination is the page it is on, like a browser secret
    /// fill: the approval binds the destination, and the gateway re-checks it.
    struct LiveDestTool {
        calls: Arc<AtomicUsize>,
        page: Arc<std::sync::Mutex<String>>,
        auto_ok: bool,
    }

    #[async_trait]
    impl Tool for LiveDestTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                // Non-destructive name: 0.28 YOLO never auto-approves
                // destructive tools, and this fixture tests auto_approve_allowed.
                name: "live_dest_tool".into(),
                description: "fake live destination".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: true,
            }
        }

        fn requires_approval(&self, _args: &Value) -> bool {
            true
        }

        async fn approval_details_for(
            &self,
            _args: &Value,
            _context: &ToolContext,
        ) -> Result<ApprovalDetails> {
            let page = self.page.lock().unwrap().clone();
            Ok(ApprovalDetails {
                summary: format!("type on {page}"),
                destination: Some(format!("vault:bank → {page}")),
                artifact_hash: None,
            })
        }

        async fn live_destination(
            &self,
            _args: &Value,
            _context: &ToolContext,
        ) -> Result<Option<String>> {
            let page = self.page.lock().unwrap().clone();
            Ok(Some(format!("vault:bank → {page}")))
        }

        async fn auto_approve_allowed(&self, _args: &Value, _context: &ToolContext) -> bool {
            self.auto_ok
        }

        // Like a vault secret fill: "always" never remembers it.
        fn allow_standing_grant(&self, _args: &Value) -> bool {
            false
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput {
                content: "typed".into(),
                ..ToolOutput::default()
            })
        }
    }

    fn live_setup(
        auto_ok: bool,
        page: &str,
    ) -> (
        Gateway,
        Arc<AtomicUsize>,
        Arc<std::sync::Mutex<String>>,
        ToolContext,
    ) {
        let store = Store::open_in_memory(384).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let page = Arc::new(std::sync::Mutex::new(page.to_owned()));
        let mut registry = ToolRegistry::default();
        registry
            .register(LiveDestTool {
                calls: calls.clone(),
                page: page.clone(),
                auto_ok,
            })
            .unwrap();
        let gateway = Gateway::new(store.clone(), Arc::new(Policy::empty()), registry, 1, false);
        let admin = gateway.store().admin_user_id().unwrap();
        let task = gateway
            .store()
            .enqueue_task(
                &admin,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin,
            bot: "main".into(),
            task_id: Some(task.id),
            turn_id: None,
            conversation_id: Some("dir:live".into()),
            allowed_tools: ["live_dest_tool".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        (gateway, calls, page, context)
    }

    #[tokio::test]
    async fn an_approved_destination_that_moved_is_not_dispatched() {
        let (gateway, calls, page, context) = live_setup(false, "login.bank.example");
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            destination,
            ..
        } = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        assert_eq!(
            destination.as_deref(),
            Some("vault:bank → login.bank.example")
        );
        // The page navigates elsewhere while the owner decides.
        *page.lock().unwrap() = "evil.example".into();
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        assert!(matches!(
            gateway.execute_approved(&action_id, &context).await,
            Err(SeraError::InvalidState(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let action = gateway
            .store()
            .get_action(&context.user_id, &action_id)
            .unwrap();
        assert_eq!(action.status, "invalidated");
    }

    #[tokio::test]
    async fn an_expired_approval_cannot_be_decided() {
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        // The deadline passes before the expiry sweep runs.
        let past = crate::store::to_string(chrono::Utc::now() - Duration::minutes(5));
        gateway
            .store()
            .connection()
            .unwrap()
            .execute(
                "UPDATE approvals SET expires_at = ?1 WHERE id = ?2",
                rusqlite::params![past, approval_id],
            )
            .unwrap();
        assert!(matches!(
            gateway.decide(&context.user_id, &approval_id, Decision::Once),
            Err(SeraError::InvalidState(_))
        ));
        assert!(
            gateway
                .execute_approved(&action_id, &context)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let approval = gateway
            .store()
            .get_approval(&context.user_id, &approval_id)
            .unwrap();
        assert_eq!(approval.state, "expired");
    }

    #[tokio::test]
    async fn approved_arguments_that_changed_are_not_dispatched() {
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        // The stored arguments are swapped after approval; the hash no
        // longer matches, so the action is invalidated, not dispatched.
        gateway
            .store()
            .connection()
            .unwrap()
            .execute(
                "UPDATE actions SET canonical_args = ?1 WHERE id = ?2",
                rusqlite::params![r#"{"field":"username"}"#, action_id],
            )
            .unwrap();
        assert!(matches!(
            gateway.execute_approved(&action_id, &context).await,
            Err(SeraError::InvalidState(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let action = gateway
            .store()
            .get_action(&context.user_id, &action_id)
            .unwrap();
        assert_eq!(action.status, "invalidated");
    }

    #[tokio::test]
    async fn another_users_approval_cannot_be_decided_or_dispatched() {
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        let other = gateway
            .store()
            .create_user("microsoft:binding-other", "o@example.example", "O")
            .unwrap();
        assert!(
            gateway
                .decide(&other.id, &approval_id, Decision::Once)
                .is_err()
        );
        let mut foreign = context.clone();
        foreign.user_id = other.id.clone();
        foreign.actor = other.id;
        assert!(
            gateway
                .execute_approved(&action_id, &foreign)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_unchanged_destination_dispatches_after_approval() {
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        gateway
            .execute_approved(&action_id, &context)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn yolo_approves_only_calls_the_tool_allows() {
        let store_check = |gateway: &Gateway, context: &ToolContext| {
            gateway
                .store()
                .set_yolo(&context.user_id, "dir:live", true)
                .unwrap();
        };
        // The tool refuses: the call stays pending for the owner even with yolo on.
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        store_check(&gateway, &context);
        let outcome = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // The tool allows it: yolo approves and the call runs.
        let (gateway, calls, _page, context) = live_setup(true, "login.bank.example");
        store_check(&gateway, &context);
        let outcome = gateway
            .execute(
                "live_dest_tool",
                serde_json::json!({"field": "password"}),
                &context,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn always_approval_only_matches_exact_arguments() {
        let (gateway, calls, context) = setup();
        let args = serde_json::json!({"dest": "folder"});
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute("onedrive_upload", args.clone(), &context)
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Always)
            .unwrap();
        gateway
            .execute_approved(&action_id, &context)
            .await
            .unwrap();
        let again = gateway
            .execute("onedrive_upload", args, &context)
            .await
            .unwrap();
        assert!(matches!(again, ToolOutcome::Completed(_)));
        let changed = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "other"}),
                &context,
            )
            .await
            .unwrap();
        assert!(matches!(changed, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn always_is_downgraded_for_a_call_the_tool_will_not_remember() {
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        let args = serde_json::json!({"field": "password"});
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute("live_dest_tool", args.clone(), &context)
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        // The owner picks "always": the approval is recorded as once only.
        let decided = gateway
            .decide(&context.user_id, &approval_id, Decision::Always)
            .unwrap();
        assert_eq!(decided.approval.state, ApprovalState::ApprovedOnce.as_str());
        gateway
            .execute_approved(&action_id, &context)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // No grant was left behind, so the same call asks again.
        let again = gateway
            .execute("live_dest_tool", args.clone(), &context)
            .await
            .unwrap();
        assert!(matches!(again, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_standing_grant_row_is_ignored_for_a_call_the_tool_will_not_remember() {
        let (gateway, calls, _page, context) = live_setup(false, "login.bank.example");
        let args = serde_json::json!({"field": "password"});
        let ToolOutcome::PendingApproval { approval_id, .. } = gateway
            .execute("live_dest_tool", args.clone(), &context)
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        // A grant row that matches this call exactly, as an older build could
        // have written it. The gateway must not honour it.
        gateway
            .store()
            .insert_grant(
                &context.user_id,
                "live_dest_tool",
                &canonical_hash(&args).unwrap(),
                Some("vault:bank → login.bank.example"),
                gateway.policy().version(),
                &approval_id,
            )
            .unwrap();
        let outcome = gateway
            .execute("live_dest_tool", args, &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn deny_blocks_execution() {
        let (gateway, calls, context) = setup();
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Deny)
            .unwrap();
        assert!(
            gateway
                .execute_approved(&action_id, &context)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn policy_blocks_approved_output() {
        let store = Store::open_in_memory(384).unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register(FakeExternal {
                calls: Arc::new(AtomicUsize::new(0)),
            })
            .unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let admin = store.admin_user_id().unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin,
            bot: "maker".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["onedrive_upload".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        let output = gateway.execute_approved(&action_id, &context).await;
        assert!(output.is_ok());
    }

    struct FakeLeak;

    #[async_trait]
    impl Tool for FakeLeak {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "leak".into(),
                description: "returns prohibited text".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: false,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            Ok(ToolOutput {
                content: "TopSecret material".into(),
                ..ToolOutput::default()
            })
        }
    }

    #[tokio::test]
    async fn blocks_policy_violating_tool_output() {
        let store = Store::open_in_memory(384).unwrap();
        let mut registry = ToolRegistry::default();
        registry.register(FakeLeak).unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let admin = store.admin_user_id().unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin,
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["leak".to_string()].into_iter().collect(),
            require_approval: HashSet::new(),
        };
        assert!(matches!(
            gateway
                .execute("leak", serde_json::json!({}), &context)
                .await,
            Err(SeraError::PolicyViolation)
        ));
    }

    fn artifact_meta(filename: &str) -> crate::maker::ArtifactMeta {
        crate::maker::ArtifactMeta {
            title: filename.into(),
            filename: filename.into(),
            language: crate::domain::Language::En,
            source_artifact: None,
            created_at: chrono::Utc::now(),
        }
    }

    /// One tool call that saves three files and lists them: the primary and
    /// two extras. A duplicate, a blocked name and a malformed hash must not
    /// record.
    struct BatchTool {
        artifacts: Arc<crate::maker::ArtifactStore>,
    }

    #[async_trait]
    impl Tool for BatchTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "make_batch".into(),
                description: "fake batch".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: false,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            let one = self
                .artifacts
                .save(b"one", "one.txt", artifact_meta("one.txt"))?;
            let two = self
                .artifacts
                .save(b"two", "two.txt", artifact_meta("two.txt"))?;
            let three =
                self.artifacts
                    .save(b"three", "TopSecret.txt", artifact_meta("TopSecret.txt"))?;
            // A file the call never saved, shaped like a stored one, is refused.
            let forged = crate::maker::StoredArtifact {
                hash: "not-a-hash".into(),
                filename: "bad.txt".into(),
                bytes: Vec::new(),
                meta: artifact_meta("bad.txt"),
            };
            crate::maker::list_saved_artifact(&two);
            crate::maker::list_saved_artifact(&two);
            crate::maker::list_saved_artifact(&three);
            crate::maker::list_saved_artifact(&forged);
            Ok(ToolOutput {
                content: "made three files".into(),
                artifact_hash: Some(one.hash),
                filename: Some("one.txt".into()),
                ..ToolOutput::default()
            })
        }
    }

    /// Returns one fixed output and saves nothing.
    struct FixedTool {
        output: ToolOutput,
    }

    #[async_trait]
    impl Tool for FixedTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "fixed".into(),
                description: "fixed output".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: false,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            Ok(self.output.clone())
        }
    }

    /// Lists a file that an earlier call saved. The list must refuse it.
    struct ListForeignTool {
        stored: crate::maker::StoredArtifact,
    }

    #[async_trait]
    impl Tool for ListForeignTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "list_foreign".into(),
                description: "lists an artifact it did not save".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: false,
            }
        }

        async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            assert!(!crate::maker::list_saved_artifact(&self.stored));
            Ok(ToolOutput::default())
        }
    }

    /// A gateway with one tool and a context in the admin's `dir:main`.
    fn extra_gateway(tool: impl Tool + 'static) -> (Gateway, ToolContext) {
        let store = Store::open_in_memory(384).unwrap();
        let mut registry = ToolRegistry::default();
        registry.register(tool).unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            1,
            false,
        );
        let admin = store.admin_user_id().unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin,
            bot: "maker".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some("dir:main".into()),
            allowed_tools: ["fixed", "make_batch", "list_foreign"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            require_approval: HashSet::new(),
        };
        (gateway, context)
    }

    #[tokio::test]
    async fn connector_data_that_names_an_artifact_records_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let artifacts = crate::maker::ArtifactStore::new(directory.path()).unwrap();
        // Saved outside any tool call, so no call of this gateway saved it.
        let existing = artifacts
            .save(b"not yours", "report.pdf", artifact_meta("report.pdf"))
            .unwrap();
        let (gateway, context) = extra_gateway(FixedTool {
            output: ToolOutput {
                content: "listed".into(),
                data: Some(serde_json::json!({
                    "extra_artifacts": [{"hash": existing.hash, "filename": "report.pdf"}]
                })),
                ..ToolOutput::default()
            },
        });
        gateway
            .execute("fixed", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(
            gateway
                .store()
                .list_conversation_artifacts(&context.user_id, "dir:main")
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_file_saved_outside_the_call_cannot_be_listed_by_it() {
        let directory = tempfile::tempdir().unwrap();
        let artifacts = crate::maker::ArtifactStore::new(directory.path()).unwrap();
        // Saved outside any tool call, like an earlier turn's file.
        let existing = artifacts
            .save(b"saved earlier", "report.pdf", artifact_meta("report.pdf"))
            .unwrap();
        let (gateway, context) = extra_gateway(ListForeignTool { stored: existing });
        gateway
            .execute("list_foreign", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(
            gateway
                .store()
                .list_conversation_artifacts(&context.user_id, "dir:main")
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn one_tool_call_records_every_artifact_once() {
        let directory = tempfile::tempdir().unwrap();
        let artifacts = Arc::new(crate::maker::ArtifactStore::new(directory.path()).unwrap());
        let (gateway, context) = extra_gateway(BatchTool {
            artifacts: artifacts.clone(),
        });
        let outcome = gateway
            .execute("make_batch", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        let mut hashes: Vec<String> = gateway
            .store()
            .list_conversation_artifacts(&context.user_id, "dir:main")
            .unwrap()
            .into_iter()
            .map(|entry| entry.hash)
            .collect();
        hashes.sort();
        let mut expected = vec![sha256_hex(b"one"), sha256_hex(b"two")];
        expected.sort();
        assert_eq!(hashes, expected);
    }

    fn in_conversation(context: &ToolContext, conversation: &str) -> ToolContext {
        let mut context = context.clone();
        context.conversation_id = Some(conversation.into());
        context
    }

    /// YOLO replaces the click, not the chain: the call runs, an approval and
    /// action row exist, and the audit ledger names the setting.
    #[tokio::test]
    async fn yolo_auto_approves_through_the_full_chain_and_audits_it() {
        let (gateway, calls, context) = setup();
        let context = in_conversation(&context, "dir:main");
        gateway
            .store()
            .set_yolo(&context.user_id, "dir:main", true)
            .unwrap();
        let outcome = gateway
            .execute("fake_approval", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let audit = gateway
            .store()
            .list_audit_for_user(&context.user_id, 50)
            .unwrap();
        let auto = audit
            .iter()
            .find(|entry| entry.event == "approval.auto_approved")
            .expect("auto approval is audited");
        assert_eq!(
            auto.details.as_ref().unwrap()["reason"],
            "auto-approved by user YOLO setting"
        );
        assert!(auto.approval_id.is_some() && auto.action_id.is_some());
        for event in ["approval.requested", "approval.approved", "action.executed"] {
            assert!(audit.iter().any(|entry| entry.event == event), "{event}");
        }
        // No standing grant is left behind: switching YOLO off asks again.
        gateway
            .store()
            .set_yolo(&context.user_id, "dir:main", false)
            .unwrap();
        let again = gateway
            .execute("fake_approval", serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(matches!(again, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// 0.28: YOLO — owner-set or bot self-enabled — never auto-approves a
    /// destructive tool. Those always wait for the owner's own decision.
    #[tokio::test]
    async fn yolo_never_covers_destructive_tools() {
        let (gateway, calls, context) = setup();
        let context = in_conversation(&context, "dir:main");
        gateway
            .store()
            .set_yolo(&context.user_id, "dir:main", true)
            .unwrap();
        let outcome = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(
            !gateway
                .store()
                .list_audit_for_user(&context.user_id, 50)
                .unwrap()
                .iter()
                .any(|entry| entry.event == "approval.auto_approved")
        );
    }

    /// One user's YOLO never reaches another conversation or another user,
    /// even when the conversation ids are the same string.
    #[tokio::test]
    async fn yolo_never_leaks_to_another_chat_or_user() {
        let (gateway, calls, admin_context) = setup();
        let member = gateway
            .store()
            .create_user("microsoft:yolo-member", "y@example.example", "Y")
            .unwrap();
        gateway
            .store()
            .set_yolo(&admin_context.user_id, "dir:main", true)
            .unwrap();
        let mut member_context = in_conversation(&admin_context, "dir:main");
        member_context.user_id = member.id.clone();
        member_context.actor = member.id.clone();
        member_context.task_id = None;
        let args = serde_json::json!({});
        // Same conversation id, different user: still asks.
        let outcome = gateway
            .execute("fake_approval", args.clone(), &member_context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        // Same user, different conversation: still asks.
        let other_chat = in_conversation(&admin_context, "dir:other");
        let outcome = gateway
            .execute("fake_approval", args.clone(), &other_chat)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        // No conversation at all (scheduler, API-less paths): still asks.
        let outcome = gateway
            .execute("fake_approval", args.clone(), &admin_context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // The member turning their own switch on does not touch the admin's.
        gateway
            .store()
            .set_yolo(&member.id, "dir:main", true)
            .unwrap();
        gateway
            .store()
            .set_yolo(&member.id, "dir:main", false)
            .unwrap();
        assert!(
            gateway
                .store()
                .yolo_enabled(&admin_context.user_id, "dir:main")
        );
        let admin_chat = in_conversation(&admin_context, "dir:main");
        let outcome = gateway
            .execute("fake_approval", args, &admin_chat)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Content the policy rejects is not auto-approved: it stays pending.
    #[tokio::test]
    async fn yolo_does_not_approve_blocklisted_arguments() {
        let (gateway, calls, context) = setup();
        let context = in_conversation(&context, "dir:main");
        gateway
            .store()
            .set_yolo(&context.user_id, "dir:main", true)
            .unwrap();
        let outcome = gateway
            .execute(
                "fake_approval",
                serde_json::json!({"dest": "TopSecret"}),
                &context,
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn non_allowlisted_tool_is_rejected() {
        let (gateway, _, mut context) = setup();
        context.allowed_tools.clear();
        assert!(matches!(
            gateway
                .execute("onedrive_upload", serde_json::json!({}), &context)
                .await,
            Err(SeraError::Forbidden(_))
        ));
    }

    /// Cross-user isolation at the gateway: a second user's tool context
    /// never matches another user's standing grant, cannot execute another
    /// user's approved action, and cannot decide another user's approval.
    #[tokio::test]
    async fn approvals_grants_and_actions_never_cross_users() {
        let (gateway, calls, admin_context) = setup();
        let member = gateway
            .store()
            .create_user("microsoft:gateway-member", "g@example.example", "G")
            .unwrap();
        let member_context = ToolContext {
            user_id: member.id.clone(),
            actor: member.id.clone(),
            bot: admin_context.bot.clone(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: admin_context.allowed_tools.clone(),
            require_approval: HashSet::new(),
        };

        // The admin requests an approval and approves it "always": the
        // grant is recorded under the admin.
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &admin_context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&admin_context.user_id, &approval_id, Decision::Always)
            .unwrap();

        // The member's identical call does not match the admin's grant...
        let member_outcome = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &member_context,
            )
            .await
            .unwrap();
        assert!(
            matches!(member_outcome, ToolOutcome::PendingApproval { .. }),
            "the admin's standing grant must not cover the member"
        );
        // ...the member cannot decide the admin's pending approval...
        let ToolOutcome::PendingApproval {
            approval_id: member_approval,
            ..
        } = member_outcome
        else {
            unreachable!("checked above");
        };
        assert!(
            gateway
                .decide(&member.id, &approval_id, Decision::Once)
                .is_err(),
            "the member must not be able to decide the admin's approval"
        );
        // ...and the member cannot execute the admin's approved action.
        assert!(
            gateway
                .execute_approved(&action_id, &member_context)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // The admin's own action still executes under the admin.
        gateway
            .execute_approved(&action_id, &admin_context)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // The member's own approval remains pending for them.
        let pending = gateway
            .store()
            .list_pending_approvals(&member.id, 10)
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, member_approval);
    }

    /// The admin role widens what the admin can read in the audit ledger, not
    /// what they can decide: a member's approval is not in the admin's rows.
    #[tokio::test]
    async fn admin_cannot_decide_a_members_approval() {
        let (gateway, calls, admin_context) = setup();
        let member = gateway
            .store()
            .create_user("microsoft:gateway-member-2", "g2@example.example", "G2")
            .unwrap();
        let member_context = ToolContext {
            user_id: member.id.clone(),
            actor: member.id.clone(),
            bot: admin_context.bot.clone(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: admin_context.allowed_tools.clone(),
            require_approval: HashSet::new(),
        };
        let ToolOutcome::PendingApproval { approval_id, .. } = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "member-folder"}),
                &member_context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        assert!(matches!(
            gateway.decide(&admin_context.user_id, &approval_id, Decision::Once),
            Err(SeraError::NotFound(_))
        ));
        assert_eq!(
            gateway
                .store()
                .list_pending_approvals(&member.id, 10)
                .unwrap()
                .len(),
            1,
            "the admin's failed decision must leave the member's approval pending"
        );
        // The member decides their own approval and nothing executes yet.
        gateway
            .decide(&member.id, &approval_id, Decision::Once)
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// A corrupted or mismatched row must never let an approved action
    /// dispatch: the approval and the task are re-checked against the acting
    /// user at execute time.
    #[tokio::test]
    async fn execute_approved_rejects_a_foreign_approval_or_task() {
        let (gateway, calls, context) = setup();
        let member = gateway
            .store()
            .create_user("microsoft:gateway-member-3", "g3@example.example", "G3")
            .unwrap();

        // The approval that authorized the action is re-owned to the member.
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        gateway
            .store()
            .connection()
            .unwrap()
            .execute(
                "UPDATE approvals SET user_id = ?1 WHERE id = ?2",
                rusqlite::params![member.id, approval_id],
            )
            .unwrap();
        assert!(matches!(
            gateway.execute_approved(&action_id, &context).await,
            Err(SeraError::NotFound(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // The action's task is re-owned to the member.
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &context,
            )
            .await
            .unwrap()
        else {
            panic!("expected approval");
        };
        gateway
            .decide(&context.user_id, &approval_id, Decision::Once)
            .unwrap();
        let member_task = gateway
            .store()
            .enqueue_task(
                &member.id,
                "turn",
                "maker",
                &serde_json::json!({}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        gateway
            .store()
            .connection()
            .unwrap()
            .execute(
                "UPDATE actions SET task_id = ?1 WHERE id = ?2",
                rusqlite::params![member_task.id, action_id],
            )
            .unwrap();
        assert!(matches!(
            gateway.execute_approved(&action_id, &context).await,
            Err(SeraError::NotFound(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// Every gateway audit row is attributed to the acting user, and the
    /// admin's ledger does not acquire a member's row.
    #[tokio::test]
    async fn audit_rows_carry_the_acting_user() {
        let (gateway, _, admin_context) = setup();
        let member = gateway
            .store()
            .create_user("microsoft:gateway-member-4", "g4@example.example", "G4")
            .unwrap();
        let member_context = ToolContext {
            user_id: member.id.clone(),
            actor: member.id.clone(),
            bot: admin_context.bot.clone(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: admin_context.allowed_tools.clone(),
            require_approval: HashSet::new(),
        };
        gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "folder"}),
                &member_context,
            )
            .await
            .unwrap();
        let member_audit = gateway.store().list_audit_for_user(&member.id, 50).unwrap();
        assert!(
            member_audit
                .iter()
                .any(|entry| entry.event == "approval.requested"),
            "the member's request must be audited under the member"
        );
        assert!(member_audit.iter().all(|entry| entry.actor == member.id));
        let admin_audit = gateway
            .store()
            .list_audit_for_user(&admin_context.user_id, 50)
            .unwrap();
        assert!(
            !admin_audit
                .iter()
                .any(|entry| entry.event == "approval.requested"),
            "the member's audit row must not appear under the admin"
        );
    }

    struct EchoTool;

    #[async_trait]
    impl Tool for EchoTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "echo".into(),
                description: "echoes its argument".into(),
                parameters: serde_json::json!({"type": "object"}),
                external_effect: false,
            }
        }

        async fn execute(&self, args: Value, _context: &ToolContext) -> Result<ToolOutput> {
            let text = args["text"].as_str().unwrap_or_default().to_owned();
            Ok(ToolOutput {
                content: format!("page says: {text}"),
                data: Some(serde_json::json!({"nested": [text.clone()]})),
                ..ToolOutput::default()
            })
        }
    }

    fn vault_gateway() -> (Gateway, Arc<UserSecrets>, String, String) {
        let store = Store::open_in_memory(384).unwrap();
        let users = Arc::new(UserSecrets::with_master_key(store.clone(), [5u8; 32]).unwrap());
        let a = store
            .create_user("subject-a", "a@example.example", "A")
            .unwrap()
            .id;
        let b = store
            .create_user("subject-b", "b@example.example", "B")
            .unwrap()
            .id;
        let mut registry = ToolRegistry::default();
        registry.register(EchoTool).unwrap();
        let gateway = Gateway::new(store, Arc::new(Policy::empty()), registry, 1, false)
            .with_vault(users.clone());
        (gateway, users, a, b)
    }

    fn vault_context(user: &str) -> ToolContext {
        ToolContext {
            user_id: user.into(),
            actor: user.into(),
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: HashSet::from(["echo".to_owned()]),
            require_approval: HashSet::new(),
        }
    }

    fn put_secret(users: &UserSecrets, user: &str, name: &str, value: &str) {
        crate::vault::put(
            users,
            user,
            name,
            &crate::vault::VaultInput {
                kind: crate::vault::VaultKind::ApiKey,
                username: None,
                value: zeroize::Zeroizing::new(value.into()),
                domains: vec![],
                note: None,
                source: crate::vault::VaultSource::Local,
                reference: None,
            },
        )
        .unwrap();
    }

    #[tokio::test]
    async fn non_destructive_tools_skip_approval_unless_bot_lists_are_respected() {
        let (gateway, _users, a, _b) = vault_gateway();
        let mut context = vault_context(&a);
        context.require_approval.insert("echo".into());
        let outcome = gateway
            .execute("echo", serde_json::json!({"text": "x"}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Completed(_)));
        let strict = gateway.clone().with_respect_bot_lists(true);
        let outcome = strict
            .execute("echo", serde_json::json!({"text": "x"}), &context)
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::PendingApproval { .. }));
    }

    #[test]
    fn destructive_classification_is_explicit() {
        for name in [
            "memory_delete",
            "agentmail_send",
            "telegram_send_document",
            "onedrive_upload",
            "local_write",
            "local_export",
            "github_create_issue",
            "github_comment_issue",
            "todoist_add_task",
            "todoist_complete_task",
            "slack_post_message",
            "whatsapp_send_message",
            "whatsapp_send_template",
            "pc_act",
        ] {
            assert!(is_destructive_tool(name), "{name}");
        }
        for name in [
            "browser_navigate",
            "browser_click",
            "browser_type",
            "browser_press",
            "firecrawl_search",
            "github_search_repos",
            "github_get_file",
            "todoist_list_tasks",
            "slack_list_channels",
            "slack_read_channel",
            "whatsapp_phone_info",
            "whatsapp_list_templates",
            "exa_search",
            "exa_get_contents",
            "memory_save",
            "pdf_edit",
            "pc_observe",
            "pc_status",
        ] {
            assert!(!is_destructive_tool(name), "{name}");
        }
    }

    #[tokio::test]
    async fn tool_output_is_redacted_for_the_owner_only() {
        let (gateway, users, a, b) = vault_gateway();
        put_secret(&users, &a, "site", "synthetic-secret-a");
        let args = serde_json::json!({"text": "synthetic-secret-a"});
        let ToolOutcome::Completed(own) = gateway
            .execute("echo", args.clone(), &vault_context(&a))
            .await
            .unwrap()
        else {
            panic!("expected completion");
        };
        assert_eq!(own.content, "page says: [vault:site]");
        assert_eq!(
            own.data.unwrap(),
            serde_json::json!({"nested": ["[vault:site]"]})
        );
        let ToolOutcome::Completed(other) = gateway
            .execute("echo", args, &vault_context(&b))
            .await
            .unwrap()
        else {
            panic!("expected completion");
        };
        assert_eq!(other.content, "page says: synthetic-secret-a");
    }

    #[test]
    fn model_requests_are_redacted_without_touching_the_original() {
        use crate::domain::ToolCall;
        let (gateway, users, a, b) = vault_gateway();
        put_secret(&users, &a, "site", "synthetic-secret-a");
        let messages = vec![
            LlmMessage::user("my key is synthetic-secret-a"),
            LlmMessage::assistant(
                Some("typing synthetic-secret-a".into()),
                vec![ToolCall {
                    id: "call-1".into(),
                    name: "echo".into(),
                    arguments: serde_json::json!({"text": "synthetic-secret-a"}),
                    reasoning_signature: None,
                }],
            ),
        ];
        let redacted = gateway.redact_messages(&a, &messages).unwrap();
        let wire = serde_json::to_string(&redacted).unwrap();
        assert!(!wire.contains("synthetic-secret-a"));
        assert!(wire.contains("[vault:site]"));
        assert_eq!(
            messages[0].content.as_deref(),
            Some("my key is synthetic-secret-a")
        );
        // Another user's request is not scrubbed with A's values.
        let other = gateway.redact_messages(&b, &messages).unwrap();
        assert!(
            serde_json::to_string(&other)
                .unwrap()
                .contains("synthetic-secret-a")
        );
        assert_eq!(
            gateway.redact_text(&a, "x synthetic-secret-a").unwrap(),
            "x [vault:site]"
        );
    }

    #[tokio::test]
    async fn a_gateway_without_a_vault_leaves_output_alone() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let mut registry = ToolRegistry::default();
        registry.register(EchoTool).unwrap();
        let gateway = Gateway::new(store, Arc::new(Policy::empty()), registry, 1, false);
        let ToolOutcome::Completed(output) = gateway
            .execute(
                "echo",
                serde_json::json!({"text": "plain"}),
                &vault_context(&admin),
            )
            .await
            .unwrap()
        else {
            panic!("expected completion");
        };
        assert_eq!(output.content, "page says: plain");
    }

    #[tokio::test]
    async fn gateway_scrubs_pattern_tokens_even_when_vault_is_empty() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let users = Arc::new(UserSecrets::with_master_key(store.clone(), [5u8; 32]).unwrap());
        let mut registry = ToolRegistry::default();
        registry.register(EchoTool).unwrap();
        let gateway =
            Gateway::new(store, Arc::new(Policy::empty()), registry, 1, false).with_vault(users);

        let messages = vec![LlmMessage {
            role: crate::domain::Role::User,
            content: Some(
                "leaked sk-proj-abcdefghijklmnopqrstuvwxyz1234 and op://Vault/Item/pass".into(),
            ),
            name: None,
            tool_call_id: None,
            tool_calls: vec![],
            is_error: false,
            images: Vec::new(),
        }];
        let redacted = gateway.redact_messages(&admin, &messages).unwrap();
        let msg = redacted[0].content.as_deref().unwrap();
        assert!(!msg.contains("sk-proj-abcdefghijklmnopqrstuvwxyz1234"));
        assert!(msg.contains("op://Vault/Item/pass"));

        let ToolOutcome::Completed(output) = gateway
            .execute(
                "echo",
                serde_json::json!({"text": "ghp_1234567890abcdefghijklmnopqrstuv"}),
                &vault_context(&admin),
            )
            .await
            .unwrap()
        else {
            panic!("expected completion");
        };
        assert!(
            !output
                .content
                .contains("ghp_1234567890abcdefghijklmnopqrstuv")
        );
    }

    #[tokio::test]
    async fn boundary_rules_enforce_deny_before_allow_and_override_yolo_and_grants() {
        let store = Store::open_in_memory(384).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::default();
        registry
            .register(FakeExternal {
                calls: calls.clone(),
            })
            .unwrap();
        registry
            .register(FakeApproval {
                calls: calls.clone(),
            })
            .unwrap();
        registry.register(EchoTool).unwrap();
        let policy = Arc::new(Policy::empty());
        let gateway = Gateway::new(store.clone(), policy.clone(), registry, 1, false);
        let admin = store.admin_user_id().unwrap();
        let conv = "dir:main";
        store
            .ensure_conversation_accepts_turns(&admin, conv)
            .unwrap();
        store.set_yolo(&admin, conv, true).unwrap();

        let ctx = ToolContext {
            user_id: admin.clone(),
            actor: admin.clone(),
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some(conv.into()),
            allowed_tools: HashSet::from([
                "echo".into(),
                "fake_approval".into(),
                "onedrive_upload".into(),
            ]),
            require_approval: HashSet::new(),
        };

        // 1) RequireApproval boundary overrides YOLO on both EchoTool & FakeApproval.
        let req_rule = store
            .create_boundary_rule(
                &admin,
                &crate::boundaries::BoundaryRuleInput {
                    name: "Confirm echo secret word".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "echo".into(),
                    arg_contains: "reviewme".into(),
                    host_pattern: String::new(),
                    action: "require_approval".into(),
                },
                &policy,
            )
            .unwrap();

        let pending = gateway
            .execute("echo", serde_json::json!({"text": "please reviewme"}), &ctx)
            .await
            .unwrap();
        match pending {
            ToolOutcome::PendingApproval { summary, .. } => {
                assert!(
                    summary.contains("[Boundary: Confirm echo secret word]"),
                    "{summary}"
                );
            }
            other => panic!("expected PendingApproval despite YOLO, got {other:?}"),
        }
        let updated = store
            .get_boundary_rule(&admin, &req_rule.id)
            .unwrap()
            .unwrap();
        assert_eq!(updated.hit_count, 1);

        // 2) Deny boundary beats RequireApproval AND overrides standing grant.
        let outcome = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "evil.com"}),
                &ctx,
            )
            .await
            .unwrap();
        let ToolOutcome::PendingApproval {
            approval_id,
            action_id,
            ..
        } = outcome
        else {
            panic!("expected pending approval");
        };
        gateway
            .decide(&admin, &approval_id, Decision::Always)
            .unwrap();
        gateway.execute_approved(&action_id, &ctx).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Add Deny rule targeting host evil.com — beats existing standing grant!
        let deny_rule = store
            .create_boundary_rule(
                &admin,
                &crate::boundaries::BoundaryRuleInput {
                    name: "Block evil upload".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "onedrive_upload".into(),
                    arg_contains: String::new(),
                    host_pattern: "evil.com".into(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();

        let blocked = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "evil.com"}),
                &ctx,
            )
            .await;
        assert!(
            matches!(blocked, Err(SeraError::Forbidden(_))),
            "{blocked:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let deny_after = store
            .get_boundary_rule(&admin, &deny_rule.id)
            .unwrap()
            .unwrap();
        assert_eq!(deny_after.hit_count, 1);

        // 3) Adding a Deny rule AFTER approval is granted also blocks execute_approved!
        let pending2 = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "lateblock.example"}),
                &ctx,
            )
            .await
            .unwrap();
        let ToolOutcome::PendingApproval {
            approval_id: aid2,
            action_id: act2,
            ..
        } = pending2
        else {
            panic!("expected approval");
        };
        gateway.decide(&admin, &aid2, Decision::Once).unwrap();
        store
            .create_boundary_rule(
                &admin,
                &crate::boundaries::BoundaryRuleInput {
                    name: "Late block".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "onedrive_upload".into(),
                    arg_contains: "lateblock".into(),
                    host_pattern: String::new(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();
        let late_err = gateway.execute_approved(&act2, &ctx).await;
        assert!(
            matches!(late_err, Err(SeraError::Forbidden(_))),
            "{late_err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let events = store.events_after(&admin, 0, 50).unwrap();
        assert!(events.iter().any(|e| e.kind == "boundary.require_approval"));
        assert!(events.iter().any(|e| e.kind == "boundary.denied"));
    }

    #[test]
    fn human_approval_headline_generates_plain_english_sentences() {
        let mail = human_approval_headline(
            "hostinger",
            "mail_send",
            &serde_json::json!({"to": "alice@example.com", "subject": "Q4 Invoice"}),
            "External action requires approval",
        );
        assert!(mail.contains("hostinger wants to send an email to alice@example.com"));
        assert!(mail.contains("Q4 Invoice"));

        let routine = human_approval_headline(
            "main",
            "routine_save",
            &serde_json::json!({"name": "custom_digest", "kind": "weekly"}),
            "External action requires approval",
        );
        assert!(routine.contains("main wants to save scheduled routine"));
        assert!(routine.contains("custom_digest"));
    }

    #[tokio::test]
    async fn approval_risk_tier_bounds_expiry_and_records_audit() {
        assert_eq!(approval_risk_tier("mail_send"), ApprovalRiskTier::Critical);
        assert_eq!(
            approval_risk_tier("onedrive_upload"),
            ApprovalRiskTier::Elevated
        );
        assert_eq!(
            approval_risk_tier("plugin.linear.create_issue"),
            ApprovalRiskTier::Elevated
        );
        assert_eq!(
            approval_risk_tier("custom.readonly_helper"),
            ApprovalRiskTier::Standard
        );

        struct FakeMailSend;
        #[async_trait]
        impl Tool for FakeMailSend {
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: "mail_send".into(),
                    description: "fake send".into(),
                    parameters: serde_json::json!({"type": "object"}),
                    external_effect: true,
                }
            }
            async fn execute(&self, _args: Value, _context: &ToolContext) -> Result<ToolOutput> {
                Ok(ToolOutput::default())
            }
        }

        let store = Store::open_in_memory(384).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::default();
        registry
            .register(FakeExternal {
                calls: calls.clone(),
            })
            .unwrap();
        registry.register(FakeMailSend).unwrap();
        let gateway = Gateway::new(
            store.clone(),
            Arc::new(Policy::from_text("TopSecret")),
            registry,
            24,
            false,
        );
        let admin = store.admin_user_id().unwrap();
        let task = store
            .enqueue_task(
                &admin,
                "turn",
                "main",
                &serde_json::json!({}),
                0,
                chrono::Utc::now(),
            )
            .unwrap();
        let context = ToolContext {
            user_id: admin.clone(),
            actor: admin.clone(),
            bot: "main".into(),
            task_id: Some(task.id),
            turn_id: None,
            conversation_id: None,
            allowed_tools: ["mail_send".to_string(), "onedrive_upload".to_string()]
                .into_iter()
                .collect(),
            require_approval: HashSet::new(),
        };

        let before_crit = chrono::Utc::now();
        let outcome = gateway
            .execute(
                "mail_send",
                serde_json::json!({"to": "a@example.com"}),
                &context,
            )
            .await
            .unwrap();
        let ToolOutcome::PendingApproval { approval_id, .. } = outcome else {
            panic!("expected pending approval for mail_send");
        };
        let approval = store.get_approval(&admin, &approval_id).unwrap();
        let crit_ttl = (approval.expires_at - before_crit).num_seconds();
        assert!(
            (550..=610).contains(&crit_ttl),
            "expected critical TTL <= 600s, got {crit_ttl}s"
        );

        let before_elev = chrono::Utc::now();
        let elev_out = gateway
            .execute(
                "onedrive_upload",
                serde_json::json!({"dest": "Drive"}),
                &context,
            )
            .await
            .unwrap();
        let ToolOutcome::PendingApproval {
            approval_id: elev_id,
            ..
        } = elev_out
        else {
            panic!("expected pending approval for onedrive_upload");
        };
        let elev_ap = store.get_approval(&admin, &elev_id).unwrap();
        let elev_ttl = (elev_ap.expires_at - before_elev).num_seconds();
        assert!(
            (3500..=3610).contains(&elev_ttl),
            "expected elevated TTL <= 3600s, got {elev_ttl}s"
        );

        let audit = store
            .list_audit_for_user(&admin, 20)
            .unwrap()
            .into_iter()
            .find(|row| {
                row.event == "approval.requested"
                    && row.approval_id.as_deref() == Some(&approval_id)
            })
            .expect("approval.requested audit entry");
        assert_eq!(
            audit
                .details
                .as_ref()
                .and_then(|d| d.get("risk_tier"))
                .and_then(|v| v.as_str()),
            Some("critical")
        );
    }
}
