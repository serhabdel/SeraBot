//! Named Action Boundary Rules (deny-before-allow gateway policy + dry-run
//! simulator, v0.75.1).
//!
//! Each user owns up to [`MAX_BOUNDARY_RULES_PER_USER`] UID-scoped rules stored
//! in SQLite (`boundary_rules`, migration 0059). Rules are evaluated
//! deterministically inside [`crate::gateway::Gateway`] BEFORE tool execution:
//!
//! 1. **Deny rules always win first** (`action = 'deny'`), even if the
//!    conversation has YOLO enabled, a matching standing grant exists, or the
//!    tool is on `OWN_CHAT_DELIVERY_TOOLS`.
//! 2. **Require-approval rules** (`action = 'require_approval'`) force explicit
//!    owner approval with no YOLO auto-approve and no standing grant bypass.
//! 3. Rules can match by bot glob (`bot_pattern`), tool glob (`tool_pattern`),
//!    argument/destination substring (`arg_contains`), and/or extracted URL host
//!    or email domain glob (`host_pattern`).
//! 4. **Dry-run simulation** (`Store::dry_run_boundary_rule`) tests a proposed
//!    rule against the acting user's historical audit & action records before
//!    saving it, returning exact matches without altering live enforcement state.

use std::collections::BTreeSet;

use chrono::{SecondsFormat, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::domain::new_id;
use crate::error::{Result, SeraError};
use crate::policy::Policy;
use crate::store::Store;
use crate::util::truncate_chars;

pub const MAX_BOUNDARY_RULES_PER_USER: usize = 64;
const MAX_DRY_RUN_PREVIEW: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryAction {
    Deny,
    RequireApproval,
}

impl BoundaryAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::RequireApproval => "require_approval",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deny" | "block" => Ok(Self::Deny),
            "require_approval" | "approve" | "ask" => Ok(Self::RequireApproval),
            other => Err(SeraError::Validation(format!(
                "invalid boundary action '{other}'; expected 'deny' or 'require_approval'"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundaryRule {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub bot_pattern: String,
    pub tool_pattern: String,
    pub arg_contains: String,
    pub host_pattern: String,
    pub action: String,
    pub hit_count: i64,
    pub last_hit_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl BoundaryRule {
    pub fn parsed_action(&self) -> BoundaryAction {
        BoundaryAction::parse(&self.action).unwrap_or(BoundaryAction::RequireApproval)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundaryRuleInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_star")]
    pub bot_pattern: String,
    #[serde(default = "default_star")]
    pub tool_pattern: String,
    #[serde(default)]
    pub arg_contains: String,
    #[serde(default)]
    pub host_pattern: String,
    #[serde(default = "default_deny")]
    pub action: String,
}

fn default_true() -> bool {
    true
}

fn default_star() -> String {
    "*".to_owned()
}

fn default_deny() -> String {
    "deny".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundaryDecision {
    Allow,
    Deny(BoundaryRule),
    RequireApproval(BoundaryRule),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunMatch {
    pub audit_id: i64,
    pub at: String,
    pub event: String,
    pub tool: String,
    pub bot: String,
    pub destination: Option<String>,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunReport {
    pub scanned: usize,
    pub matched_count: usize,
    pub matches: Vec<DryRunMatch>,
}

#[derive(Debug, Clone)]
pub struct NormalizedRule {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub bot_pattern: String,
    pub tool_pattern: String,
    pub arg_contains: String,
    pub host_pattern: String,
    pub action: BoundaryAction,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn check_single_line_text(field: &str, raw: &str, max_chars: usize) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.chars().any(char::is_control) {
        return Err(SeraError::Validation(format!(
            "{field} must not contain control characters"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(SeraError::Validation(format!(
            "{field} must be at most {max_chars} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_rule_input(input: &BoundaryRuleInput, policy: &Policy) -> Result<NormalizedRule> {
    let name = check_single_line_text("name", &input.name, 100)?;
    if name.is_empty() {
        return Err(SeraError::Validation("boundary name is required".into()));
    }
    let description = check_single_line_text("description", &input.description, 300)?;
    let mut bot_pattern =
        check_single_line_text("bot_pattern", &input.bot_pattern, 160)?.to_ascii_lowercase();
    if bot_pattern.is_empty() {
        bot_pattern = "*".to_owned();
    }
    let mut tool_pattern =
        check_single_line_text("tool_pattern", &input.tool_pattern, 160)?.to_ascii_lowercase();
    if tool_pattern.is_empty() {
        tool_pattern = "*".to_owned();
    }
    let host_pattern =
        check_single_line_text("host_pattern", &input.host_pattern, 160)?.to_ascii_lowercase();
    let arg_contains = check_single_line_text("arg_contains", &input.arg_contains, 240)?;
    let action = BoundaryAction::parse(&input.action)?;

    if bot_pattern == "*"
        && tool_pattern == "*"
        && host_pattern.is_empty()
        && arg_contains.is_empty()
    {
        return Err(SeraError::Validation(
            "boundary rule must narrow at least one condition (bot_pattern, tool_pattern, host_pattern, or arg_contains)".into(),
        ));
    }

    if !policy.is_allowed(&name) || !policy.is_allowed(&description) {
        return Err(SeraError::PolicyViolation);
    }

    Ok(NormalizedRule {
        name,
        description,
        enabled: input.enabled,
        bot_pattern,
        tool_pattern,
        arg_contains,
        host_pattern,
        action,
    })
}

/// Deterministic linear-time wildcard matcher (`*` matches any sequence of
/// characters, `?` matches any single character). Case-insensitive.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.trim().to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.trim().to_ascii_lowercase().chars().collect();
    if p == ['*'] {
        return true;
    }
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_ti) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Extract URL hostnames and email domains from arbitrary text (canonical JSON
/// args or destination strings), lowercased and deduplicated.
pub fn extract_hosts_and_domains(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    for raw in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
            )
    }) {
        let token = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '\\'));
        if token.is_empty() {
            continue;
        }
        if let Some((_, rest)) = token.split_once("://") {
            let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or(rest);
            let authority = authority.rsplit('@').next().unwrap_or(authority);
            let host = if authority.starts_with('[') {
                authority
                    .split_once(']')
                    .map(|(inside, _)| &inside[1..])
                    .unwrap_or(authority)
            } else {
                authority.split(':').next().unwrap_or(authority)
            };
            let clean = host.trim_matches('.').to_ascii_lowercase();
            if !clean.is_empty() {
                out.insert(clean);
            }
            continue;
        }
        if let Some((local, domain)) = token.split_once('@')
            && !local.is_empty()
            && !local.contains('@')
            && domain.contains('.')
        {
            let clean = domain
                .split(&['/', '?', '#', ':'][..])
                .next()
                .unwrap_or(domain)
                .trim_matches('.')
                .to_ascii_lowercase();
            if !clean.is_empty()
                && clean
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                out.insert(clean);
            }
        }
    }
    out.into_iter().collect()
}

/// Return true if `rule` matches the given `(bot, tool, canonical_args, destination)`.
pub fn rule_matches(
    rule: &BoundaryRule,
    bot: &str,
    tool: &str,
    canonical_args: &str,
    destination: Option<&str>,
) -> bool {
    if !wildcard_match(&rule.bot_pattern, bot) {
        return false;
    }
    if !wildcard_match(&rule.tool_pattern, tool) {
        return false;
    }
    if !rule.arg_contains.is_empty() {
        let needle = rule.arg_contains.to_ascii_lowercase();
        let in_args = canonical_args.to_ascii_lowercase().contains(&needle);
        let in_dest = destination
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains(&needle);
        if !in_args && !in_dest {
            return false;
        }
    }
    if !rule.host_pattern.is_empty() {
        let mut hosts = extract_hosts_and_domains(canonical_args);
        if let Some(dest) = destination {
            let dest_trim = dest.trim().to_ascii_lowercase();
            if !dest_trim.is_empty()
                && !dest_trim.contains(' ')
                && !dest_trim.contains("://")
                && !dest_trim.contains('@')
                && dest_trim.contains('.')
            {
                hosts.push(dest_trim);
            }
            hosts.extend(extract_hosts_and_domains(dest));
        }
        let matched = hosts.iter().any(|h| wildcard_match(&rule.host_pattern, h));
        if !matched {
            return false;
        }
    }
    true
}

/// Evaluate all enabled rules using **deny-before-allow** precedence:
/// every enabled `'deny'` rule is checked before any `'require_approval'` rule.
pub fn evaluate_boundaries(
    rules: &[BoundaryRule],
    bot: &str,
    tool: &str,
    canonical_args: &str,
    destination: Option<&str>,
) -> BoundaryDecision {
    for rule in rules
        .iter()
        .filter(|r| r.enabled && r.parsed_action() == BoundaryAction::Deny)
    {
        if rule_matches(rule, bot, tool, canonical_args, destination) {
            return BoundaryDecision::Deny(rule.clone());
        }
    }
    for rule in rules
        .iter()
        .filter(|r| r.enabled && r.parsed_action() == BoundaryAction::RequireApproval)
    {
        if rule_matches(rule, bot, tool, canonical_args, destination) {
            return BoundaryDecision::RequireApproval(rule.clone());
        }
    }
    BoundaryDecision::Allow
}

fn boundary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BoundaryRule> {
    Ok(BoundaryRule {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        enabled: row.get::<_, i64>(4)? != 0,
        bot_pattern: row.get(5)?,
        tool_pattern: row.get(6)?,
        arg_contains: row.get(7)?,
        host_pattern: row.get(8)?,
        action: row.get(9)?,
        hit_count: row.get(10)?,
        last_hit_at: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

impl Store {
    pub fn list_boundary_rules(&self, user_id: &str) -> Result<Vec<BoundaryRule>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT id, user_id, name, description, enabled, bot_pattern, tool_pattern,
                    arg_contains, host_pattern, action, hit_count, last_hit_at, created_at, updated_at
             FROM boundary_rules
             WHERE user_id = ?1
             ORDER BY CASE WHEN action = 'deny' THEN 0 ELSE 1 END, updated_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![user_id], boundary_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_boundary_rule(&self, user_id: &str, id: &str) -> Result<Option<BoundaryRule>> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT id, user_id, name, description, enabled, bot_pattern, tool_pattern,
                        arg_contains, host_pattern, action, hit_count, last_hit_at, created_at, updated_at
                 FROM boundary_rules
                 WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                boundary_from_row,
            )
            .optional()
            .map_err(SeraError::from)
    }

    pub fn create_boundary_rule(
        &self,
        user_id: &str,
        input: &BoundaryRuleInput,
        policy: &Policy,
    ) -> Result<BoundaryRule> {
        let norm = validate_rule_input(input, policy)?;
        let id = new_id();
        let now = now_iso();
        {
            let connection = self.connection()?;
            let count: i64 = connection.query_row(
                "SELECT COUNT(*) FROM boundary_rules WHERE user_id = ?1",
                params![user_id],
                |row| row.get(0),
            )?;
            if count as usize >= MAX_BOUNDARY_RULES_PER_USER {
                return Err(SeraError::Validation(format!(
                    "at most {MAX_BOUNDARY_RULES_PER_USER} boundary rules allowed per member"
                )));
            }
            connection.execute(
                "INSERT INTO boundary_rules(
                    id, user_id, name, description, enabled, bot_pattern, tool_pattern,
                    arg_contains, host_pattern, action, hit_count, last_hit_at, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, NULL, ?11, ?11)",
                params![
                    id,
                    user_id,
                    norm.name,
                    norm.description,
                    i64::from(norm.enabled),
                    norm.bot_pattern,
                    norm.tool_pattern,
                    norm.arg_contains,
                    norm.host_pattern,
                    norm.action.as_str(),
                    now,
                ],
            )?;
        }
        self.get_boundary_rule(user_id, &id)?
            .ok_or_else(|| SeraError::Internal("inserted boundary rule missing".into()))
    }

    pub fn update_boundary_rule(
        &self,
        user_id: &str,
        id: &str,
        input: &BoundaryRuleInput,
        policy: &Policy,
    ) -> Result<Option<BoundaryRule>> {
        let norm = validate_rule_input(input, policy)?;
        let now = now_iso();
        let changed = {
            let connection = self.connection()?;
            connection.execute(
                "UPDATE boundary_rules
                 SET name = ?1, description = ?2, enabled = ?3, bot_pattern = ?4,
                     tool_pattern = ?5, arg_contains = ?6, host_pattern = ?7,
                     action = ?8, updated_at = ?9
                 WHERE id = ?10 AND user_id = ?11",
                params![
                    norm.name,
                    norm.description,
                    i64::from(norm.enabled),
                    norm.bot_pattern,
                    norm.tool_pattern,
                    norm.arg_contains,
                    norm.host_pattern,
                    norm.action.as_str(),
                    now,
                    id,
                    user_id,
                ],
            )?
        };
        if changed == 0 {
            return Ok(None);
        }
        self.get_boundary_rule(user_id, id)
    }

    pub fn delete_boundary_rule(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM boundary_rules WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
        )?;
        Ok(changed > 0)
    }

    pub fn record_boundary_hit(&self, user_id: &str, id: &str) -> Result<()> {
        let now = now_iso();
        let connection = self.connection()?;
        connection.execute(
            "UPDATE boundary_rules
             SET hit_count = hit_count + 1, last_hit_at = ?1
             WHERE id = ?2 AND user_id = ?3",
            params![now, id, user_id],
        )?;
        Ok(())
    }

    /// Simulate a boundary rule against the acting user's historical audit
    /// and action records without persisting or mutating anything.
    pub fn dry_run_boundary_rule(
        &self,
        user_id: &str,
        input: &BoundaryRuleInput,
        policy: &Policy,
        limit: usize,
    ) -> Result<DryRunReport> {
        let norm = validate_rule_input(input, policy)?;
        let candidate = BoundaryRule {
            id: "dry-run".into(),
            user_id: user_id.to_owned(),
            name: norm.name,
            description: norm.description,
            enabled: true,
            bot_pattern: norm.bot_pattern,
            tool_pattern: norm.tool_pattern,
            arg_contains: norm.arg_contains,
            host_pattern: norm.host_pattern,
            action: norm.action.as_str().to_owned(),
            hit_count: 0,
            last_hit_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        };

        let cap = limit.clamp(1, 500) as i64;
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT a.id, a.at, a.event, a.tool, a.details_json,
                    act.canonical_args, act.destination, t.bot
             FROM audit_log a
             LEFT JOIN actions act ON act.id = a.action_id
             LEFT JOIN tasks t ON t.id = a.task_id
             WHERE COALESCE(t.user_id, act.user_id, a.actor) = ?1
               AND a.tool IS NOT NULL
             ORDER BY a.id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![user_id, cap], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })?;

        let mut scanned = 0usize;
        let mut matched_count = 0usize;
        let mut matches = Vec::new();
        for item in rows {
            let (audit_id, at, event, tool, details_json, canonical_args, action_dest, task_bot) =
                item?;
            scanned += 1;
            let details_val: Option<Value> = details_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok());
            let bot = task_bot
                .or_else(|| {
                    details_val
                        .as_ref()
                        .and_then(|v| v.get("bot").and_then(Value::as_str).map(str::to_owned))
                })
                .unwrap_or_else(|| "*".to_owned());
            let destination = action_dest.or_else(|| {
                details_val.as_ref().and_then(|v| {
                    v.get("destination")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
            });
            let combined_args = match (&canonical_args, &details_json) {
                (Some(c), Some(d)) => format!("{c}\n{d}"),
                (Some(c), None) => c.clone(),
                (None, Some(d)) => d.clone(),
                (None, None) => String::new(),
            };
            if rule_matches(
                &candidate,
                &bot,
                &tool,
                &combined_args,
                destination.as_deref(),
            ) {
                matched_count += 1;
                if matches.len() < MAX_DRY_RUN_PREVIEW {
                    // Typed text stays in the approval; the preview is history.
                    let combined_args = match canonical_args {
                        Some(args) if tool == crate::computer_control::PC_ACT_TOOL => {
                            crate::computer_control::audit_args(&args)
                        }
                        _ => combined_args,
                    };
                    let preview_raw = if !combined_args.is_empty() {
                        truncate_chars(&combined_args, 140)
                    } else {
                        json!({"tool": tool, "bot": bot}).to_string()
                    };
                    let preview = if policy.is_allowed(&preview_raw) {
                        preview_raw
                    } else {
                        "[withheld by policy]".to_owned()
                    };
                    matches.push(DryRunMatch {
                        audit_id,
                        at,
                        event,
                        tool,
                        bot,
                        destination,
                        preview,
                    });
                }
            }
        }
        Ok(DryRunReport {
            scanned,
            matched_count,
            matches,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matching_is_case_insensitive_and_linear() {
        assert!(wildcard_match("*", "mail_send"));
        assert!(wildcard_match("mail_*", "MAIL_SEND"));
        assert!(wildcard_match("*_delete", "custom_tool_delete"));
        assert!(wildcard_match("bot-?", "bot-a"));
        assert!(!wildcard_match("bot-?", "bot-ab"));
        assert!(!wildcard_match("mail_*", "browser_click"));
        // Long adversarial star pattern stays fast.
        let pat = "*a*b*c*d*e*f*";
        let txt = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
        assert!(!wildcard_match(pat, txt));
    }

    #[test]
    fn extract_hosts_and_domains_reads_urls_and_emails() {
        let sample =
            r#"{"to":"alice@ExternalCorp.com","url":"https://api.Example.org:8443/v1/send?x=1"}"#;
        let hosts = extract_hosts_and_domains(sample);
        assert!(hosts.contains(&"externalcorp.com".to_owned()), "{hosts:?}");
        assert!(hosts.contains(&"api.example.org".to_owned()), "{hosts:?}");
    }

    #[test]
    fn deny_before_allow_and_pattern_matching() {
        let ask_rule = BoundaryRule {
            id: "r1".into(),
            user_id: "u1".into(),
            name: "Confirm mail".into(),
            description: String::new(),
            enabled: true,
            bot_pattern: "*".into(),
            tool_pattern: "mail_*".into(),
            arg_contains: String::new(),
            host_pattern: String::new(),
            action: "require_approval".into(),
            hit_count: 0,
            last_hit_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let deny_rule = BoundaryRule {
            id: "r2".into(),
            user_id: "u1".into(),
            name: "Block evil domain".into(),
            description: String::new(),
            enabled: true,
            bot_pattern: "*".into(),
            tool_pattern: "*".into(),
            arg_contains: String::new(),
            host_pattern: "*competitor.com".into(),
            action: "deny".into(),
            hit_count: 0,
            last_hit_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let args = r#"{"to":"ceo@sub.competitor.com"}"#;
        match evaluate_boundaries(
            &[ask_rule.clone(), deny_rule],
            "mail",
            "mail_send",
            args,
            None,
        ) {
            BoundaryDecision::Deny(rule) => assert_eq!(rule.id, "r2"),
            other => panic!("expected Deny, got {other:?}"),
        }
        match evaluate_boundaries(
            &[ask_rule],
            "mail",
            "mail_list",
            r#"{"folder":"INBOX"}"#,
            None,
        ) {
            BoundaryDecision::RequireApproval(rule) => assert_eq!(rule.id, "r1"),
            other => panic!("expected RequireApproval, got {other:?}"),
        }
    }

    #[test]
    fn validation_rejects_unrestricted_all_wildcard_and_policy_blocks() {
        let policy = Policy::from_text("topsecret");
        let empty = BoundaryRuleInput {
            name: "Everything".into(),
            description: String::new(),
            enabled: true,
            bot_pattern: "*".into(),
            tool_pattern: "*".into(),
            arg_contains: String::new(),
            host_pattern: String::new(),
            action: "deny".into(),
        };
        assert!(validate_rule_input(&empty, &policy).is_err());

        let policy_bad = BoundaryRuleInput {
            name: "Block topsecret".into(),
            description: String::new(),
            enabled: true,
            bot_pattern: "*".into(),
            tool_pattern: "mail_*".into(),
            arg_contains: String::new(),
            host_pattern: String::new(),
            action: "deny".into(),
        };
        assert!(matches!(
            validate_rule_input(&policy_bad, &policy),
            Err(SeraError::PolicyViolation)
        ));
    }

    #[test]
    fn store_crud_and_dry_run_are_uid_scoped() {
        let store = Store::open_in_memory(384).unwrap();
        let policy = Policy::from_text("forbidden_secret");
        let alice = store
            .create_user("sub-b-a", "ba@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-b-b", "bb@example.example", "Bob")
            .unwrap();

        let created = store
            .create_boundary_rule(
                &alice.id,
                &BoundaryRuleInput {
                    name: "Block external mail".into(),
                    description: "Never send mail to competitor.com".into(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "mail_*".into(),
                    arg_contains: String::new(),
                    host_pattern: "*competitor.com".into(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();
        assert_eq!(store.list_boundary_rules(&alice.id).unwrap().len(), 1);
        assert!(store.list_boundary_rules(&bob.id).unwrap().is_empty());
        assert!(!store.delete_boundary_rule(&bob.id, &created.id).unwrap());

        // Seed Alice's historical action + audit row matching competitor.com
        let act = store
            .create_action(
                &alice.id,
                "mail_send",
                None,
                None,
                r#"{"to":"alice@competitor.com"}"#,
                "hash1",
                Some("alice@competitor.com"),
                None,
                policy.version(),
            )
            .unwrap();
        store
            .record_audit(
                &alice.id,
                "approval.requested",
                Some("mail_send"),
                None,
                None,
                Some(&act.id),
                Some(policy.version()),
                Some(&json!({"destination": "alice@competitor.com"})),
            )
            .unwrap();

        let sim_input = BoundaryRuleInput {
            name: "Dry run check".into(),
            description: String::new(),
            enabled: true,
            bot_pattern: "*".into(),
            tool_pattern: "mail_*".into(),
            arg_contains: String::new(),
            host_pattern: "*competitor.com".into(),
            action: "deny".into(),
        };
        let alice_report = store
            .dry_run_boundary_rule(&alice.id, &sim_input, &policy, 50)
            .unwrap();
        assert_eq!(alice_report.matched_count, 1);
        assert_eq!(alice_report.matches[0].tool, "mail_send");

        let bob_report = store
            .dry_run_boundary_rule(&bob.id, &sim_input, &policy, 50)
            .unwrap();
        assert_eq!(bob_report.matched_count, 0);
    }
}
