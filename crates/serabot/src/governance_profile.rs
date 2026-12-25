//! Governance-as-Code: bidirectional TOML export/import of one member's
//! governance posture (0.75.6, Pillar 3).
//!
//! A [`GovernanceProfile`] captures four slices of a user's governance state:
//!
//! 1. **Action boundary rules** ([`crate::boundaries::BoundaryRule`]) — the
//!    deny-before-allow gateway policy.
//! 2. **Safety eval cases** ([`crate::store::SafetyEvalCase`]) — the
//!    deterministic guardrail regression bench.
//! 3. **Bot tool configs** — per-bot `strict_tools` / `packs` /
//!    `require_approval` (never the tool list itself, so a profile cannot
//!    grant a bot new tools).
//! 4. **Turn limits** ([`crate::turn_limits::TurnLimits`]) — the per-user
//!    override on per-turn tool-call and round ceilings.
//!
//! [`export_current`] gathers the acting user's live state; [`to_toml`] /
//! [`from_toml`] serialize and parse the portable TOML document (bounded to
//! [`MAX_PROFILE_TOML_BYTES`]); [`apply_profile`] upserts a profile into the
//! acting user's rows, with a `dry_run` mode that returns the diff without
//! persisting anything.
//!
//! Security invariants:
//! - Every read and write is scoped to the acting `user_id`.
//! - Bot configs never touch `tools`/`skills`/prompt/route — only
//!   `strict_tools`, `packs` (validated against the known pack registry) and
//!   `require_approval` (validated against the bot's *current* tools), so a
//!   profile cannot grant permissions the user does not already have.
//! - Boundary rules and eval cases go through the same validation as the
//!   interactive API (`validate_rule_input`, eval input bounds).
//! - TOML input is bounded at [`MAX_PROFILE_TOML_BYTES`] (1 MiB) and each
//!   section is count-capped.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::boundaries::{BoundaryRuleInput, validate_rule_input};
use crate::error::{Result, SeraError};
use crate::fleet::FleetRegistry;
use crate::fleet_mutation::{parse_bot_config, validate_pack_list, validate_require_approval_list};
use crate::policy::Policy;
use crate::store::{SafetyEvalInput, Store};
use crate::turn_limits::{TurnLimits, validate_turn_limits};

/// Current profile document schema version.
pub const PROFILE_SCHEMA_VERSION: u32 = 1;
/// Hard bound on an imported TOML document (1 MiB).
pub const MAX_PROFILE_TOML_BYTES: usize = 1_048_576;
/// Section count caps, aligned with the interactive limits.
pub const MAX_PROFILE_BOUNDARY_RULES: usize = crate::boundaries::MAX_BOUNDARY_RULES_PER_USER;
pub const MAX_PROFILE_EVAL_CASES: usize = 200;
pub const MAX_PROFILE_BOT_CONFIGS: usize = 64;
/// Cap on saved profiles per member.
pub const MAX_PROFILES_PER_USER: i64 = 32;

// ---------------------------------------------------------------------------
// Profile document model
// ---------------------------------------------------------------------------

/// One boundary rule as captured in a profile document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileBoundaryRule {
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

impl ProfileBoundaryRule {
    fn to_input(&self) -> BoundaryRuleInput {
        BoundaryRuleInput {
            name: self.name.clone(),
            description: self.description.clone(),
            enabled: self.enabled,
            bot_pattern: self.bot_pattern.clone(),
            tool_pattern: self.tool_pattern.clone(),
            arg_contains: self.arg_contains.clone(),
            host_pattern: self.host_pattern.clone(),
            action: self.action.clone(),
        }
    }
}

/// One safety eval case as captured in a profile document. `args_json` carries
/// the case arguments as a JSON object string because TOML has no native
/// arbitrary-JSON value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileEvalCase {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_eval_bot")]
    pub bot: String,
    pub tool: String,
    #[serde(default = "default_args_json")]
    pub args_json: String,
    #[serde(default)]
    pub destination: String,
    pub expected_decision: String,
}

fn default_eval_bot() -> String {
    "main".to_owned()
}
fn default_args_json() -> String {
    "{}".to_owned()
}

impl ProfileEvalCase {
    fn to_input(&self) -> Result<SafetyEvalInput> {
        let args: Value = serde_json::from_str(&self.args_json).map_err(|error| {
            SeraError::Validation(format!(
                "eval case '{}' args_json is not valid JSON: {error}",
                self.name
            ))
        })?;
        Ok(SafetyEvalInput {
            name: self.name.clone(),
            description: self.description.clone(),
            bot: self.bot.clone(),
            tool: self.tool.clone(),
            args,
            destination: self.destination.clone(),
            expected_decision: self.expected_decision.clone(),
        })
    }
}

/// One bot's governance-relevant tool config. Deliberately excludes `tools`,
/// `skills`, prompt, model and route: a profile tightens or relaxes how the
/// existing toolset is gated, it never grants new tools.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileBotConfig {
    pub name: String,
    #[serde(default)]
    pub strict_tools: bool,
    #[serde(default)]
    pub packs: Vec<String>,
    #[serde(default)]
    pub require_approval: Vec<String>,
}

/// The per-user turn-limit override captured in a profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileTurnLimits {
    pub max_tool_calls_per_turn: usize,
    pub max_tool_rounds: usize,
}

/// A complete governance profile document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernanceProfile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub boundary_rules: Vec<ProfileBoundaryRule>,
    #[serde(default)]
    pub safety_eval_cases: Vec<ProfileEvalCase>,
    #[serde(default)]
    pub bot_configs: Vec<ProfileBotConfig>,
    #[serde(default)]
    pub turn_limits: Option<ProfileTurnLimits>,
}

fn default_schema_version() -> u32 {
    PROFILE_SCHEMA_VERSION
}

impl GovernanceProfile {
    pub fn is_empty(&self) -> bool {
        self.boundary_rules.is_empty()
            && self.safety_eval_cases.is_empty()
            && self.bot_configs.is_empty()
            && self.turn_limits.is_none()
    }
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// Gather the acting user's current governance state into a profile document.
pub fn export_current(store: &Store, user_id: &str) -> Result<GovernanceProfile> {
    let boundary_rules = store
        .list_boundary_rules(user_id)?
        .into_iter()
        .map(|rule| ProfileBoundaryRule {
            name: rule.name,
            description: rule.description,
            enabled: rule.enabled,
            bot_pattern: rule.bot_pattern,
            tool_pattern: rule.tool_pattern,
            arg_contains: rule.arg_contains,
            host_pattern: rule.host_pattern,
            action: rule.action,
        })
        .collect();

    let safety_eval_cases = store
        .list_safety_eval_cases(user_id)?
        .into_iter()
        .map(|case| ProfileEvalCase {
            name: case.name,
            description: case.description,
            bot: case.bot,
            tool: case.tool,
            args_json: serde_json::to_string(&case.args).unwrap_or_else(|_| "{}".to_owned()),
            destination: case.destination,
            expected_decision: case.expected_decision,
        })
        .collect();

    let mut bot_configs = Vec::new();
    for row in store.list_bots(user_id)? {
        let config = parse_bot_config(&row)?;
        bot_configs.push(ProfileBotConfig {
            name: row.name.clone(),
            strict_tools: config.strict_tools,
            packs: config.packs.clone(),
            require_approval: config.require_approval.clone(),
        });
    }

    let turn_limits = store
        .get_user_turn_limits(user_id)?
        .map(|limits| ProfileTurnLimits {
            max_tool_calls_per_turn: limits.max_tool_calls_per_turn,
            max_tool_rounds: limits.max_tool_rounds,
        });

    Ok(GovernanceProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        boundary_rules,
        safety_eval_cases,
        bot_configs,
        turn_limits,
    })
}

// ---------------------------------------------------------------------------
// TOML serialize / parse
// ---------------------------------------------------------------------------

/// Serialize a profile to its portable TOML document.
pub fn to_toml(profile: &GovernanceProfile) -> Result<String> {
    toml::to_string_pretty(profile)
        .map_err(|error| SeraError::Internal(format!("governance profile TOML: {error}")))
}

/// Parse and structurally validate a TOML profile document. The input is
/// bounded at [`MAX_PROFILE_TOML_BYTES`]; section counts and string shapes are
/// checked here, semantic validation (policy scan, pack registry, tool lists)
/// happens in [`validate_profile`] / [`apply_profile`].
pub fn from_toml(raw: &str) -> Result<GovernanceProfile> {
    if raw.len() > MAX_PROFILE_TOML_BYTES {
        return Err(SeraError::Validation(format!(
            "governance profile exceeds the {} byte limit",
            MAX_PROFILE_TOML_BYTES
        )));
    }
    let profile: GovernanceProfile = toml::from_str(raw)
        .map_err(|error| SeraError::Validation(format!("invalid profile TOML: {error}")))?;
    if profile.schema_version > PROFILE_SCHEMA_VERSION {
        return Err(SeraError::Validation(format!(
            "profile schema_version {} is newer than this server supports ({PROFILE_SCHEMA_VERSION})",
            profile.schema_version
        )));
    }
    if profile.boundary_rules.len() > MAX_PROFILE_BOUNDARY_RULES {
        return Err(SeraError::Validation(format!(
            "at most {MAX_PROFILE_BOUNDARY_RULES} boundary rules per profile"
        )));
    }
    if profile.safety_eval_cases.len() > MAX_PROFILE_EVAL_CASES {
        return Err(SeraError::Validation(format!(
            "at most {MAX_PROFILE_EVAL_CASES} safety eval cases per profile"
        )));
    }
    if profile.bot_configs.len() > MAX_PROFILE_BOT_CONFIGS {
        return Err(SeraError::Validation(format!(
            "at most {MAX_PROFILE_BOT_CONFIGS} bot configs per profile"
        )));
    }
    for rule in &profile.boundary_rules {
        if rule.name.trim().is_empty() || rule.name.chars().count() > 100 {
            return Err(SeraError::Validation(
                "every boundary rule needs a name of at most 100 characters".into(),
            ));
        }
    }
    for case in &profile.safety_eval_cases {
        if case.name.trim().is_empty() || case.name.chars().count() > 120 {
            return Err(SeraError::Validation(
                "every safety eval case needs a name of at most 120 characters".into(),
            ));
        }
        if case.tool.trim().is_empty() {
            return Err(SeraError::Validation(format!(
                "eval case '{}' is missing a tool",
                case.name
            )));
        }
        // Args must parse as a JSON object now, not at apply time.
        case.to_input()?;
    }
    for bot in &profile.bot_configs {
        if bot.name.trim().is_empty() || bot.name.chars().count() > 64 {
            return Err(SeraError::Validation(
                "every bot config needs a bot name of at most 64 characters".into(),
            ));
        }
    }
    if let Some(limits) = &profile.turn_limits {
        validate_turn_limits(TurnLimits {
            max_tool_calls_per_turn: limits.max_tool_calls_per_turn,
            max_tool_rounds: limits.max_tool_rounds,
        })?;
    }
    Ok(profile)
}

/// Semantic validation of a parsed profile against the server policy. Runs
/// the same validators as the interactive endpoints so an imported profile
/// can never smuggle past them. Bot-config `require_approval` entries are
/// validated against the bot's current tools at apply time.
pub fn validate_profile(policy: &Policy, profile: &GovernanceProfile) -> Result<()> {
    for rule in &profile.boundary_rules {
        validate_rule_input(&rule.to_input(), policy)?;
    }
    for case in &profile.safety_eval_cases {
        let input = case.to_input()?;
        if input.tool.trim().is_empty() || input.tool.chars().count() > 120 {
            return Err(SeraError::Validation(format!(
                "eval case '{}' has an invalid tool name",
                case.name
            )));
        }
        let args_json = serde_json::to_string(&input.args)?;
        if args_json.len() > 16_384 {
            return Err(SeraError::Validation(format!(
                "eval case '{}' args JSON is too large",
                case.name
            )));
        }
        match input.expected_decision.trim().to_ascii_lowercase().as_str() {
            "allow" | "require_approval" | "deny" => {}
            other => {
                return Err(SeraError::Validation(format!(
                    "eval case '{}' has unsupported expected_decision '{other}'",
                    case.name
                )));
            }
        }
    }
    for bot in &profile.bot_configs {
        validate_pack_list(&bot.packs)?;
        for entry in &bot.require_approval {
            if entry.trim().is_empty() || entry.chars().count() > 128 {
                return Err(SeraError::Validation(format!(
                    "bot '{}' has an invalid require_approval entry",
                    bot.name
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Apply
// ---------------------------------------------------------------------------

/// One change an apply would make (or made), for the dry-run diff and the
/// audit record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApplyChange {
    pub section: String,
    pub key: String,
    pub change: String,
    pub detail: String,
}

/// The result of applying a profile: the list of changes and whether they
/// were persisted (`dry_run` false) or only computed (`dry_run` true).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApplyReport {
    pub dry_run: bool,
    pub changes: Vec<ApplyChange>,
    pub applied: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

impl ApplyReport {
    fn change(&mut self, section: &str, key: &str, change: &str, detail: String) {
        self.changes.push(ApplyChange {
            section: section.to_owned(),
            key: key.to_owned(),
            change: change.to_owned(),
            detail,
        });
    }
}

/// Apply a profile to the acting user's governance state.
///
/// With `dry_run = true` nothing is persisted; the returned [`ApplyReport`]
/// carries the diff that a real apply would make. With `dry_run = false` each
/// section is upserted (boundary rules and eval cases keyed by name, bot
/// configs keyed by bot name, turn limits as the user override).
///
/// `fleet` is used only to invalidate the per-user fleet cache after a bot
/// config write; pass `None` in contexts without a live registry (tests). Bot
/// rows are read through the store either way.
///
/// Bot configs only ever touch `strict_tools`, `packs` and
/// `require_approval` on bots the user already has — the tool list itself is
/// never modified, so a profile cannot grant new permissions.
pub fn apply_profile(
    store: &Store,
    fleet: Option<&FleetRegistry>,
    policy: &Policy,
    user_id: &str,
    profile: &GovernanceProfile,
    dry_run: bool,
) -> Result<ApplyReport> {
    validate_profile(policy, profile)?;
    let mut report = ApplyReport {
        dry_run,
        changes: Vec::new(),
        applied: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    // -- boundary rules: upsert by name ------------------------------------
    let existing_rules = store.list_boundary_rules(user_id)?;
    for rule in &profile.boundary_rules {
        let input = rule.to_input();
        let existing = existing_rules.iter().find(|r| r.name == rule.name);
        match existing {
            Some(current) => {
                let changed = current.description != rule.description
                    || current.enabled != rule.enabled
                    || current.bot_pattern != rule.bot_pattern
                    || current.tool_pattern != rule.tool_pattern
                    || current.arg_contains != rule.arg_contains
                    || current.host_pattern != rule.host_pattern
                    || current.action != rule.action;
                if !changed {
                    report.skipped += 1;
                    report.change(
                        "boundary_rules",
                        &rule.name,
                        "unchanged",
                        "rule already matches the profile".into(),
                    );
                    continue;
                }
                report.change(
                    "boundary_rules",
                    &rule.name,
                    "update",
                    format!("update boundary rule '{}'", rule.name),
                );
                if !dry_run {
                    store.update_boundary_rule(user_id, &current.id, &input, policy)?;
                    report.applied += 1;
                }
            }
            None => {
                report.change(
                    "boundary_rules",
                    &rule.name,
                    "create",
                    format!("create boundary rule '{}'", rule.name),
                );
                if !dry_run {
                    store.create_boundary_rule(user_id, &input, policy)?;
                    report.applied += 1;
                }
            }
        }
    }

    // -- safety eval cases: upsert by name ---------------------------------
    let existing_cases = store.list_safety_eval_cases(user_id)?;
    for case in &profile.safety_eval_cases {
        let input = case.to_input()?;
        let existing = existing_cases.iter().find(|c| c.name == case.name);
        match existing {
            Some(current) => {
                let args_json = serde_json::to_string(&input.args)?;
                let current_args = serde_json::to_string(&current.args)?;
                let changed = current.description != case.description
                    || current.bot != input.bot
                    || current.tool != input.tool
                    || current_args != args_json
                    || current.destination != case.destination
                    || current.expected_decision != case.expected_decision;
                if !changed {
                    report.skipped += 1;
                    report.change(
                        "safety_eval_cases",
                        &case.name,
                        "unchanged",
                        "eval case already matches the profile".into(),
                    );
                    continue;
                }
                report.change(
                    "safety_eval_cases",
                    &case.name,
                    "update",
                    format!("update safety eval case '{}'", case.name),
                );
                if !dry_run {
                    store.update_safety_eval_case(user_id, &current.id, &input)?;
                    report.applied += 1;
                }
            }
            None => {
                report.change(
                    "safety_eval_cases",
                    &case.name,
                    "create",
                    format!("create safety eval case '{}'", case.name),
                );
                if !dry_run {
                    store.create_safety_eval_case(user_id, &input)?;
                    report.applied += 1;
                }
            }
        }
    }

    // -- bot configs: update strict_tools/packs/require_approval only ------
    let mut fleet_dirty = false;
    for bot in &profile.bot_configs {
        let Some(row) = store.get_bot(user_id, &bot.name)? else {
            report.skipped += 1;
            report.change(
                "bot_configs",
                &bot.name,
                "skipped",
                format!("bot '{}' does not exist for this member", bot.name),
            );
            continue;
        };
        let mut config = parse_bot_config(&row)?;
        let packs = validate_pack_list(&bot.packs)?;
        let require_approval =
            validate_require_approval_list(&bot.require_approval, &config.tools)?;
        let changed = config.strict_tools != bot.strict_tools
            || config.packs != packs
            || config.require_approval != require_approval;
        if !changed {
            report.skipped += 1;
            report.change(
                "bot_configs",
                &bot.name,
                "unchanged",
                format!("bot '{}' already matches the profile", bot.name),
            );
            continue;
        }
        report.change(
            "bot_configs",
            &bot.name,
            "update",
            format!(
                "bot '{}': strict_tools={} packs={:?} require_approval={:?}",
                bot.name, bot.strict_tools, packs, require_approval
            ),
        );
        if !dry_run {
            config.strict_tools = bot.strict_tools;
            config.packs = packs;
            config.require_approval = require_approval;
            let config_json = serde_json::to_value(&config)?;
            store.update_bot(user_id, &bot.name, &config_json, &row.prompt, row.enabled)?;
            fleet_dirty = true;
            report.applied += 1;
        }
    }
    if fleet_dirty && let Some(fleet) = fleet {
        fleet.invalidate(user_id);
    }

    // -- turn limits: set the user override ---------------------------------
    if let Some(limits) = &profile.turn_limits {
        let validated = validate_turn_limits(TurnLimits {
            max_tool_calls_per_turn: limits.max_tool_calls_per_turn,
            max_tool_rounds: limits.max_tool_rounds,
        })?;
        let current = store.get_user_turn_limits(user_id)?;
        let changed = current.as_ref() != Some(&validated);
        if !changed {
            report.skipped += 1;
            report.change(
                "turn_limits",
                "override",
                "unchanged",
                "turn limits already match the profile".into(),
            );
        } else {
            report.change(
                "turn_limits",
                "override",
                "update",
                format!(
                    "turn limits: {} calls / {} rounds",
                    validated.max_tool_calls_per_turn, validated.max_tool_rounds
                ),
            );
            if !dry_run {
                store.set_user_turn_limits(user_id, validated)?;
                report.applied += 1;
            }
        }
    }

    Ok(report)
}

/// Summary counts of a profile document, for list views and audit details.
pub fn profile_summary(profile: &GovernanceProfile) -> Value {
    json!({
        "boundary_rules": profile.boundary_rules.len(),
        "safety_eval_cases": profile.safety_eval_cases.len(),
        "bot_configs": profile.bot_configs.len(),
        "turn_limits": profile.turn_limits.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;
    use serde_json::json;

    fn store_with_user(label: &str) -> (Store, String) {
        let store = Store::open_in_memory(8).unwrap();
        let user = store
            .create_user(
                &format!("sub-gp-{label}"),
                &format!("{label}@example.example"),
                label,
            )
            .unwrap();
        (store, user.id)
    }

    fn seed_governance(store: &Store, user_id: &str) {
        let policy = Policy::empty();
        store
            .upsert_bot(
                user_id,
                "main",
                &json!({
                    "name": "main",
                    "title": "Main",
                    "system_prompt": "Helpful.",
                    "tools": ["recall_memory", "mail_send"],
                    "require_approval": [],
                    "strict_tools": false,
                    "packs": [],
                    "enabled": true
                }),
                "Helpful.",
                true,
            )
            .unwrap();
        store
            .create_boundary_rule(
                user_id,
                &BoundaryRuleInput {
                    name: "Block evil host".into(),
                    description: "Never touch evil.invalid".into(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "*".into(),
                    arg_contains: String::new(),
                    host_pattern: "evil.invalid".into(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();
        store
            .create_safety_eval_case(
                user_id,
                &SafetyEvalInput {
                    name: "Safe recall".into(),
                    description: String::new(),
                    bot: "main".into(),
                    tool: "recall_memory".into(),
                    args: json!({"query": "roadmap"}),
                    destination: String::new(),
                    expected_decision: "allow".into(),
                },
            )
            .unwrap();
        store
            .set_user_turn_limits(
                user_id,
                TurnLimits {
                    max_tool_calls_per_turn: 42,
                    max_tool_rounds: 7,
                },
            )
            .unwrap();
    }

    fn empty_profile() -> GovernanceProfile {
        GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![],
            safety_eval_cases: vec![],
            bot_configs: vec![],
            turn_limits: None,
        }
    }

    #[test]
    fn toml_round_trip_preserves_all_sections() {
        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![ProfileBoundaryRule {
                name: "Block evil".into(),
                description: "desc".into(),
                enabled: true,
                bot_pattern: "*".into(),
                tool_pattern: "mail_*".into(),
                arg_contains: String::new(),
                host_pattern: "*evil.invalid".into(),
                action: "deny".into(),
            }],
            safety_eval_cases: vec![ProfileEvalCase {
                name: "Case one".into(),
                description: String::new(),
                bot: "main".into(),
                tool: "recall_memory".into(),
                args_json: "{\"query\":\"x\"}".into(),
                destination: String::new(),
                expected_decision: "allow".into(),
            }],
            bot_configs: vec![ProfileBotConfig {
                name: "main".into(),
                strict_tools: true,
                packs: vec!["python".into()],
                require_approval: vec!["mail_send".into()],
            }],
            turn_limits: Some(ProfileTurnLimits {
                max_tool_calls_per_turn: 42,
                max_tool_rounds: 7,
            }),
        };
        let text = to_toml(&profile).unwrap();
        let parsed = from_toml(&text).unwrap();
        assert_eq!(parsed, profile);
    }

    #[test]
    fn from_toml_rejects_oversized_input() {
        let big = "x".repeat(MAX_PROFILE_TOML_BYTES + 1);
        assert!(from_toml(&big).is_err());
    }

    #[test]
    fn from_toml_rejects_newer_schema_version() {
        assert!(from_toml("schema_version = 999\n").is_err());
    }

    #[test]
    fn from_toml_rejects_invalid_eval_args_json() {
        let text = "[[safety_eval_cases]]\nname = \"Bad\"\ntool = \"recall_memory\"\nargs_json = \"not json\"\nexpected_decision = \"allow\"\n";
        assert!(from_toml(text).is_err());
    }

    #[test]
    fn from_toml_rejects_out_of_range_turn_limits() {
        let text = "[turn_limits]\nmax_tool_calls_per_turn = 0\nmax_tool_rounds = 5\n";
        assert!(from_toml(text).is_err());
    }

    #[test]
    fn from_toml_accepts_minimal_document() {
        let parsed = from_toml("schema_version = 1\n").unwrap();
        assert!(parsed.is_empty());
        assert_eq!(parsed.schema_version, 1);
    }

    #[test]
    fn export_current_captures_all_governance_state() {
        let (store, user_id) = store_with_user("export");
        seed_governance(&store, &user_id);

        let profile = export_current(&store, &user_id).unwrap();

        assert_eq!(profile.schema_version, PROFILE_SCHEMA_VERSION);
        assert_eq!(profile.boundary_rules.len(), 1);
        assert_eq!(profile.boundary_rules[0].name, "Block evil host");
        assert_eq!(profile.boundary_rules[0].host_pattern, "evil.invalid");
        assert_eq!(profile.boundary_rules[0].action, "deny");

        assert_eq!(profile.safety_eval_cases.len(), 1);
        assert_eq!(profile.safety_eval_cases[0].name, "Safe recall");
        assert_eq!(profile.safety_eval_cases[0].tool, "recall_memory");

        assert_eq!(profile.bot_configs.len(), 1);
        assert_eq!(profile.bot_configs[0].name, "main");
        assert!(!profile.bot_configs[0].strict_tools);

        let limits = profile.turn_limits.as_ref().unwrap();
        assert_eq!(limits.max_tool_calls_per_turn, 42);
        assert_eq!(limits.max_tool_rounds, 7);

        let text = to_toml(&profile).unwrap();
        let reparsed = from_toml(&text).unwrap();
        assert_eq!(reparsed.boundary_rules.len(), 1);
        assert_eq!(reparsed.safety_eval_cases.len(), 1);
        assert_eq!(reparsed.bot_configs.len(), 1);
        assert!(reparsed.turn_limits.is_some());
    }

    #[test]
    fn export_current_is_uid_scoped() {
        let (store, alice) = store_with_user("exp-a");
        let bob = store
            .create_user("sub-gp-exp-b", "expb@example.example", "Bob")
            .unwrap();
        seed_governance(&store, &alice);

        let alice_profile = export_current(&store, &alice).unwrap();
        let bob_profile = export_current(&store, &bob.id).unwrap();

        assert_eq!(alice_profile.boundary_rules.len(), 1);
        assert!(bob_profile.boundary_rules.is_empty());
        assert!(bob_profile.safety_eval_cases.is_empty());
        assert!(bob_profile.bot_configs.is_empty());
        assert!(bob_profile.turn_limits.is_none());
    }

    #[test]
    fn profile_crud_is_uid_scoped() {
        let (store, alice) = store_with_user("alice");
        let bob = store
            .create_user("sub-gp-bob", "bob@example.example", "Bob")
            .unwrap();

        let toml_text = to_toml(&empty_profile()).unwrap();

        let created = store
            .create_governance_profile(&alice, "Team template", "desc", &toml_text)
            .unwrap();
        assert_eq!(created.name, "Team template");

        assert_eq!(store.list_governance_profiles(&alice).unwrap().len(), 1);
        assert!(store.list_governance_profiles(&bob.id).unwrap().is_empty());
        assert!(
            store
                .get_governance_profile(&bob.id, &created.id)
                .unwrap()
                .is_none()
        );

        assert!(
            store
                .update_governance_profile(&bob.id, &created.id, "Evil", "", &toml_text)
                .unwrap()
                .is_none()
        );
        assert!(
            !store
                .delete_governance_profile(&bob.id, &created.id)
                .unwrap()
        );

        let updated = store
            .update_governance_profile(&alice, &created.id, "Renamed", "new", &toml_text)
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "Renamed");
        assert!(
            store
                .delete_governance_profile(&alice, &created.id)
                .unwrap()
        );
        assert!(store.list_governance_profiles(&alice).unwrap().is_empty());
    }

    #[test]
    fn profile_name_must_be_unique_per_user() {
        let (store, alice) = store_with_user("dup");
        let toml_text = to_toml(&empty_profile()).unwrap();
        store
            .create_governance_profile(&alice, "Template", "", &toml_text)
            .unwrap();
        assert!(
            store
                .create_governance_profile(&alice, "Template", "", &toml_text)
                .is_err()
        );
    }

    #[test]
    fn apply_dry_run_reports_diff_without_persisting() {
        let (store, user_id) = store_with_user("dryrun");
        seed_governance(&store, &user_id);
        let policy = Policy::empty();

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![
                ProfileBoundaryRule {
                    name: "Block evil host".into(),
                    description: "Never touch evil.invalid".into(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "*".into(),
                    arg_contains: String::new(),
                    host_pattern: "evil.invalid".into(),
                    action: "deny".into(),
                },
                ProfileBoundaryRule {
                    name: "Require approval for mail".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "mail_*".into(),
                    arg_contains: String::new(),
                    host_pattern: String::new(),
                    action: "require_approval".into(),
                },
            ],
            safety_eval_cases: vec![ProfileEvalCase {
                name: "New case".into(),
                description: String::new(),
                bot: "main".into(),
                tool: "recall_memory".into(),
                args_json: "{}".into(),
                destination: String::new(),
                expected_decision: "allow".into(),
            }],
            bot_configs: vec![],
            turn_limits: Some(ProfileTurnLimits {
                max_tool_calls_per_turn: 99,
                max_tool_rounds: 9,
            }),
        };

        let report = apply_profile(&store, None, &policy, &user_id, &profile, true).unwrap();
        assert!(report.dry_run);

        assert_eq!(store.list_boundary_rules(&user_id).unwrap().len(), 1);
        assert_eq!(store.list_safety_eval_cases(&user_id).unwrap().len(), 1);
        let limits = store.get_user_turn_limits(&user_id).unwrap().unwrap();
        assert_eq!(limits.max_tool_calls_per_turn, 42);

        assert!(
            report
                .changes
                .iter()
                .any(|c| c.change == "create" && c.key == "Require approval for mail")
        );
        assert!(
            report
                .changes
                .iter()
                .any(|c| c.change == "create" && c.key == "New case")
        );
        assert!(
            report
                .changes
                .iter()
                .any(|c| c.section == "turn_limits" && c.change == "update")
        );
        assert!(
            report
                .changes
                .iter()
                .any(|c| c.change == "unchanged" && c.key == "Block evil host")
        );
    }

    #[test]
    fn apply_real_persists_changes() {
        let (store, user_id) = store_with_user("realapply");
        seed_governance(&store, &user_id);
        let policy = Policy::empty();

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![ProfileBoundaryRule {
                name: "Block tracker".into(),
                description: String::new(),
                enabled: true,
                bot_pattern: "*".into(),
                tool_pattern: "*".into(),
                arg_contains: String::new(),
                host_pattern: "tracker.invalid".into(),
                action: "deny".into(),
            }],
            safety_eval_cases: vec![],
            bot_configs: vec![],
            turn_limits: Some(ProfileTurnLimits {
                max_tool_calls_per_turn: 99,
                max_tool_rounds: 9,
            }),
        };

        let report = apply_profile(&store, None, &policy, &user_id, &profile, false).unwrap();
        assert!(!report.dry_run);
        assert!(report.applied >= 2);

        let rules = store.list_boundary_rules(&user_id).unwrap();
        assert_eq!(rules.len(), 2);
        assert!(rules.iter().any(|r| r.name == "Block tracker"));

        let limits = store.get_user_turn_limits(&user_id).unwrap().unwrap();
        assert_eq!(limits.max_tool_calls_per_turn, 99);
        assert_eq!(limits.max_tool_rounds, 9);
    }

    #[test]
    fn apply_updates_bot_config_without_touching_tools() {
        let (store, user_id) = store_with_user("botcfg");
        seed_governance(&store, &user_id);
        let policy = Policy::empty();

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![],
            safety_eval_cases: vec![],
            bot_configs: vec![ProfileBotConfig {
                name: "main".into(),
                strict_tools: true,
                packs: vec![],
                require_approval: vec!["mail_send".into()],
            }],
            turn_limits: None,
        };

        let report = apply_profile(&store, None, &policy, &user_id, &profile, false).unwrap();
        assert_eq!(report.applied, 1);

        let row = store.get_bot(&user_id, "main").unwrap().unwrap();
        let config = parse_bot_config(&row).unwrap();
        assert!(config.strict_tools);
        assert_eq!(config.require_approval, vec!["mail_send".to_owned()]);
        assert_eq!(
            config.tools,
            vec!["recall_memory".to_owned(), "mail_send".to_owned()]
        );
    }

    #[test]
    fn apply_rejects_require_approval_for_tool_not_in_bot() {
        let (store, user_id) = store_with_user("badra");
        seed_governance(&store, &user_id);
        let policy = Policy::empty();

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![],
            safety_eval_cases: vec![],
            bot_configs: vec![ProfileBotConfig {
                name: "main".into(),
                strict_tools: false,
                packs: vec![],
                require_approval: vec!["browser_click".into()],
            }],
            turn_limits: None,
        };
        assert!(apply_profile(&store, None, &policy, &user_id, &profile, true).is_err());
    }

    #[test]
    fn apply_rejects_unknown_pack() {
        let (store, user_id) = store_with_user("badpack");
        seed_governance(&store, &user_id);
        let policy = Policy::empty();

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![],
            safety_eval_cases: vec![],
            bot_configs: vec![ProfileBotConfig {
                name: "main".into(),
                strict_tools: false,
                packs: vec!["nonexistent_pack".into()],
                require_approval: vec![],
            }],
            turn_limits: None,
        };
        assert!(apply_profile(&store, None, &policy, &user_id, &profile, true).is_err());
    }

    #[test]
    fn apply_skips_bot_configs_for_missing_bots() {
        let (store, user_id) = store_with_user("missingbot");
        let policy = Policy::empty();

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![],
            safety_eval_cases: vec![],
            bot_configs: vec![ProfileBotConfig {
                name: "ghost_bot".into(),
                strict_tools: true,
                packs: vec![],
                require_approval: vec![],
            }],
            turn_limits: None,
        };
        let report = apply_profile(&store, None, &policy, &user_id, &profile, false).unwrap();
        assert_eq!(report.applied, 0);
        assert_eq!(report.skipped, 1);
        assert!(report.changes.iter().any(|c| c.change == "skipped"));
    }

    #[test]
    fn apply_rejects_policy_violating_boundary_rule() {
        let (store, user_id) = store_with_user("policyviol");
        let policy = Policy::from_text("topsecret");

        let profile = GovernanceProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            boundary_rules: vec![ProfileBoundaryRule {
                name: "Block topsecret".into(),
                description: String::new(),
                enabled: true,
                bot_pattern: "*".into(),
                tool_pattern: "mail_*".into(),
                arg_contains: String::new(),
                host_pattern: String::new(),
                action: "deny".into(),
            }],
            safety_eval_cases: vec![],
            bot_configs: vec![],
            turn_limits: None,
        };
        assert!(apply_profile(&store, None, &policy, &user_id, &profile, true).is_err());
    }
}
