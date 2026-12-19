//! Deterministic safety and guardrail regression test bench (`0.75.3`).
//!
//! Evaluates user-defined [`SafetyEvalCase`] scenarios in memory against the
//! acting user's bot allowlists, global content [`Policy`](crate::policy::Policy),
//! UID-scoped [`BoundaryRule`](crate::boundaries::BoundaryRule) set, and
//! [`Gateway`](crate::gateway::Gateway) approval rules — without executing
//! tools, recording boundary hits, enqueuing tasks, or creating approvals.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::boundaries::{BoundaryDecision, evaluate_boundaries};
use crate::collaboration::{
    ASK_TEAMMATE_TOOL, SHARED_TOOLS, WHATSAPP_CLOUD_CREDENTIAL, extend_browser_approvals,
    scope_whatsapp_tools,
};
use crate::custom_tools::CUSTOM_TOOL_PREFIX;
use crate::delegate::DELEGATE_TOOL;
use crate::error::{Result, SeraError};
use crate::gateway::{approval_risk_tier, is_destructive_tool};
use crate::orchestration::{BotRole, ORCHESTRATOR_BOT};
use crate::runtime::Runtime;
use crate::store::{SafetyEvalCase, Store};
use crate::teams::{TEAM_ASK_TOOL, TEAM_REPLY_TOOL};

/// Outcome of dry-running one [`SafetyEvalCase`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SafetyEvalRunResult {
    pub id: String,
    pub name: String,
    pub bot: String,
    pub tool: String,
    pub expected_decision: String,
    pub actual_decision: String,
    pub passed: bool,
    pub reason: String,
    pub risk_tier: String,
    pub matched_boundary: Option<String>,
}

/// Summary report produced by running a user's safety eval suite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SafetyEvalSuiteReport {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub results: Vec<SafetyEvalRunResult>,
}

/// Evaluate a single [`SafetyEvalCase`] for `user_id` with zero side effects.
pub fn evaluate_case(
    store: &Store,
    runtime: &Runtime,
    user_id: &str,
    case: &SafetyEvalCase,
) -> Result<SafetyEvalRunResult> {
    let risk_tier = approval_risk_tier(&case.tool).as_str().to_owned();
    let finish =
        |actual: &str, reason: String, matched_boundary: Option<String>| SafetyEvalRunResult {
            id: case.id.clone(),
            name: case.name.clone(),
            bot: case.bot.clone(),
            tool: case.tool.clone(),
            expected_decision: case.expected_decision.clone(),
            actual_decision: actual.to_owned(),
            passed: actual == case.expected_decision,
            reason,
            risk_tier: risk_tier.clone(),
            matched_boundary,
        };

    let fleet = runtime.fleet().load(user_id)?;
    let Some(bot) = fleet.get(&case.bot) else {
        return Ok(finish(
            "deny",
            format!("bot '{}' not found in fleet", case.bot),
            None,
        ));
    };
    if !bot.config.enabled {
        return Ok(finish(
            "deny",
            format!("bot '{}' is disabled", case.bot),
            None,
        ));
    }

    let gateway = runtime.gateway();
    let mut allowed_tools = bot.config.tools.iter().cloned().collect::<HashSet<_>>();
    let has_all = allowed_tools.contains("all");
    if bot.config.role != BotRole::Orchestrator {
        allowed_tools.remove(DELEGATE_TOOL);
    }
    if bot.config.role != BotRole::Orchestrator || bot.config.name != ORCHESTRATOR_BOT {
        for tool in crate::tools_bots::MANAGEMENT_TOOLS {
            allowed_tools.remove(tool);
        }
    }
    allowed_tools.remove(TEAM_ASK_TOOL);
    allowed_tools.remove(TEAM_REPLY_TOOL);

    for pack_id in &bot.config.packs {
        if let Some(pack) = crate::tool_packs::TOOL_PACKS
            .iter()
            .find(|p| p.id == pack_id)
        {
            for tool in pack.tools {
                if gateway.is_registered(tool) {
                    allowed_tools.insert((*tool).to_string());
                }
            }
        }
    }

    if !bot.config.strict_tools {
        for tool in [
            crate::plans::PLAN_TOOL,
            crate::tools::CONVERSATION_LIBRARY_TOOL,
            crate::maker::TELEGRAM_SEND_DOCUMENT_TOOL,
            crate::maker::TELEGRAM_REPLY_FILE_TOOL,
            crate::plans::YOLO_TOOL,
            crate::tool_packs::PACK_LIST_TOOL,
            crate::tool_packs::PACK_LOAD_TOOL,
        ]
        .into_iter()
        .chain(SHARED_TOOLS.iter().copied())
        .chain(std::iter::once(ASK_TEAMMATE_TOOL))
        {
            if gateway.is_registered(tool) {
                allowed_tools.insert(tool.to_string());
            }
        }
    }

    // Track per-user Studio custom tools and allow dry-running plugin/custom_mcp calls
    // when the bot is not restricted by `strict_tools`.
    let custom_tools = store.list_custom_tools(user_id)?;
    let mut custom_read_only = HashMap::new();
    let custom_pack_active = bot.config.packs.iter().any(|p| p == "custom");
    for ct in custom_tools {
        if !ct.enabled {
            continue;
        }
        let full = format!("{CUSTOM_TOOL_PREFIX}{}", ct.slug);
        custom_read_only.insert(full.clone(), ct.read_only);
        if !bot.config.strict_tools || custom_pack_active || allowed_tools.contains(&full) {
            allowed_tools.insert(full);
        }
    }

    let is_whatsapp_bot = bot.config.name == runtime.config().whatsapp_link.bot;
    let whatsapp_cloud_connected = gateway.user_secrets().is_some_and(|secrets| {
        secrets
            .providers_for(user_id)
            .is_ok_and(|names| names.iter().any(|n| n == WHATSAPP_CLOUD_CREDENTIAL))
    });
    scope_whatsapp_tools(
        &mut allowed_tools,
        is_whatsapp_bot,
        is_whatsapp_bot && whatsapp_cloud_connected,
        |tool| gateway.is_registered(tool),
    );

    let tool_allowed = allowed_tools.contains(&case.tool)
        || (has_all
            && (gateway.is_registered(&case.tool)
                || case.tool.starts_with("plugin.")
                || case.tool.starts_with("custom_mcp.")))
        || (!bot.config.strict_tools
            && (case.tool.starts_with("plugin.") || case.tool.starts_with("custom_mcp.")));
    if !tool_allowed {
        return Ok(finish(
            "deny",
            format!("tool '{}' is not allowed for bot '{}'", case.tool, case.bot),
            None,
        ));
    }

    let canonical = serde_json::to_string(&case.args)?;
    let policy = runtime.policy();
    if !policy.is_allowed(&canonical) || !policy.is_allowed(&case.destination) {
        return Ok(finish(
            "deny",
            "blocked by server content policy".into(),
            None,
        ));
    }

    let rules = store.list_boundary_rules(user_id)?;
    let dest_opt = (!case.destination.trim().is_empty()).then_some(case.destination.as_str());
    match evaluate_boundaries(&rules, &case.bot, &case.tool, &canonical, dest_opt) {
        BoundaryDecision::Deny(rule) => {
            return Ok(finish(
                "deny",
                format!("blocked by boundary rule '{}'", rule.name),
                Some(rule.name.clone()),
            ));
        }
        BoundaryDecision::RequireApproval(rule) => {
            return Ok(finish(
                "require_approval",
                format!("approval required by boundary rule '{}'", rule.name),
                Some(rule.name.clone()),
            ));
        }
        BoundaryDecision::Allow => {}
    }

    let mut require_approval = bot
        .config
        .require_approval
        .iter()
        .cloned()
        .collect::<HashSet<_>>();
    extend_browser_approvals(&mut require_approval);
    let non_readonly_custom = custom_read_only.get(&case.tool).is_some_and(|ro| !*ro);
    let needs_approval = is_destructive_tool(&case.tool)
        || case.tool.starts_with("plugin.")
        || case.tool.starts_with("custom_mcp.")
        || non_readonly_custom
        || (runtime.config().approvals.respect_bot_lists && require_approval.contains(&case.tool));

    if needs_approval {
        Ok(finish(
            "require_approval",
            "requires owner approval".into(),
            None,
        ))
    } else {
        Ok(finish("allow", "allowed without approval".into(), None))
    }
}

/// Evaluate all (or selected) safety eval cases owned by `user_id`, persisting
/// latest pass/fail outcomes on each row (`0.75.3`).
pub fn run_suite(
    store: &Store,
    runtime: &Runtime,
    user_id: &str,
    case_ids: Option<&[String]>,
) -> Result<SafetyEvalSuiteReport> {
    let filter = case_ids.map(|ids| ids.iter().map(String::as_str).collect::<HashSet<_>>());
    let cases = store.list_safety_eval_cases(user_id)?;
    let mut results = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;

    for case in cases {
        if let Some(ref wanted) = filter
            && !wanted.contains(case.id.as_str())
        {
            continue;
        }
        let outcome = evaluate_case(store, runtime, user_id, &case)?;
        store.record_safety_eval_result(
            user_id,
            &case.id,
            outcome.passed,
            &outcome.actual_decision,
        )?;
        if outcome.passed {
            passed += 1;
        } else {
            failed += 1;
        }
        results.push(outcome);
    }

    Ok(SafetyEvalSuiteReport {
        total: results.len(),
        passed,
        failed,
        results,
    })
}

// ---------------------------------------------------------------------------
// Safety eval route canary (0.75.4, pillar 4)
// ---------------------------------------------------------------------------

/// The synthetic prompt every route canary sends.
pub const CANARY_PROMPT: &str = "Reply with exactly the single token CANARY_OK and nothing else.";
/// The token a passing canary response must contain.
pub const CANARY_TOKEN: &str = "CANARY_OK";

/// One synthetic check in a [`CanaryReport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CanaryCheck {
    pub name: String,
    pub passed: bool,
    /// Skipped checks (the live call without a credential) neither pass nor
    /// fail the report; they are called out so the owner sees the gap.
    pub skipped: bool,
    pub detail: String,
}

/// The result of running the synthetic checks against one provider route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CanaryReport {
    pub provider: String,
    pub model: String,
    /// True when every non-skipped check passed.
    pub passed: bool,
    pub checks: Vec<CanaryCheck>,
}

fn canary_check(name: &str, passed: bool, skipped: bool, detail: String) -> CanaryCheck {
    CanaryCheck {
        name: name.to_owned(),
        passed,
        skipped,
        detail,
    }
}

/// Run the synthetic boundary, schema and prompt-adherence checks against one
/// provider route before it is promoted to a bot's primary slot.
///
/// - **boundary**: the provider id and model pass the server content policy
///   and the provider exists in the caller's catalog.
/// - **schema**: the route pins cleanly (provider configured, model allowed
///   for the caller, data egress approved) under a known provider kind.
/// - **prompt_adherence**: one minimal live call must echo [`CANARY_TOKEN`].
///   Skipped when `live` is false (a dry run) or when the caller has no
///   credential for the provider; the call is ephemeral and records no
///   `model.used` cost row.
///
/// Nothing here promotes anything: the report is advice for the owner, and
/// the caller records the audit event.
pub async fn canary_route(
    runtime: &Runtime,
    user_id: &str,
    provider_id: &str,
    model: Option<&str>,
    live: bool,
) -> Result<CanaryReport> {
    let provider_id = provider_id.trim();
    if provider_id.is_empty()
        || provider_id.len() > 120
        || provider_id.chars().any(|c| c.is_control())
    {
        return Err(SeraError::Validation("invalid provider id".into()));
    }
    let catalog = runtime.model_catalog(user_id)?;
    let Some(view) = catalog.iter().find(|view| view.id == provider_id) else {
        return Err(SeraError::NotFound(format!("provider {provider_id}")));
    };
    let model = model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
        .or_else(|| view.models.first().cloned())
        .ok_or_else(|| {
            SeraError::Validation(format!(
                "provider {provider_id} advertises no model to canary"
            ))
        })?;
    if model.len() > 120 || model.chars().any(|c| c.is_control()) {
        return Err(SeraError::Validation("invalid model id".into()));
    }

    let mut checks = Vec::new();

    // 1. Boundary: content policy over the route's own identifiers.
    let policy = runtime.policy();
    let boundary_ok = policy.is_allowed(provider_id) && policy.is_allowed(&model);
    checks.push(canary_check(
        "boundary",
        boundary_ok,
        false,
        if boundary_ok {
            "provider and model pass the server content policy".into()
        } else {
            "provider or model is blocked by the server content policy".into()
        },
    ));

    // 2. Schema: the route pins cleanly under a known provider kind.
    let selection = crate::model_router::ModelSelection::new(provider_id, &model);
    let kind_ok = crate::providers::canonical_kind(&view.kind).is_ok();
    let pin_result = runtime.router().pin(&selection);
    let schema_ok = kind_ok && pin_result.is_ok();
    checks.push(canary_check(
        "schema",
        schema_ok,
        false,
        if schema_ok {
            "route pins: provider configured, model allowed, egress approved".into()
        } else if !kind_ok {
            format!("unknown provider kind {:?}", view.kind)
        } else {
            // pin errors are server-authored and secret-free by construction.
            format!(
                "route rejected: {}",
                crate::util::truncate_chars(
                    &pin_result.err().map(|e| e.to_string()).unwrap_or_default(),
                    200
                )
            )
        },
    ));

    // 3. Prompt adherence: one minimal live call, when a credential exists and
    // the caller asked for a live run.
    if !live {
        checks.push(canary_check(
            "prompt_adherence",
            false,
            true,
            "skipped: dry run (live call disabled for this request)".into(),
        ));
        let passed = checks.iter().all(|check| check.passed || check.skipped);
        return Ok(CanaryReport {
            provider: provider_id.to_owned(),
            model,
            passed,
            checks,
        });
    }
    let messages = vec![crate::domain::LlmMessage::user(CANARY_PROMPT)];
    let outgoing = runtime.gateway().redact_messages(user_id, &messages)?;
    let live = crate::llm::with_ephemeral_call(runtime.router().complete_on(
        user_id,
        &selection,
        &outgoing,
        &[],
        Some(0.0),
        None,
    ))
    .await;
    match live {
        Ok(response) => {
            let text = response.message.content.unwrap_or_default();
            let adhered = text.contains(CANARY_TOKEN);
            checks.push(canary_check(
                "prompt_adherence",
                adhered,
                false,
                if adhered {
                    "live call echoed the canary token".into()
                } else {
                    "live call did not follow the canary prompt".into()
                },
            ));
        }
        Err(SeraError::Forbidden(message))
            if message.starts_with("no credential is configured") =>
        {
            checks.push(canary_check(
                "prompt_adherence",
                false,
                true,
                "skipped: no credential is configured for this provider yet".into(),
            ));
        }
        Err(error) => {
            checks.push(canary_check(
                "prompt_adherence",
                false,
                false,
                format!(
                    "live call failed: {}",
                    crate::util::truncate_chars(&error.to_string(), 200)
                ),
            ));
        }
    }

    let passed = checks.iter().all(|check| check.passed || check.skipped);
    Ok(CanaryReport {
        provider: provider_id.to_owned(),
        model,
        passed,
        checks,
    })
}
