//! Budget circuit breakers & route ROI (0.75.4, pillar 4).
//!
//! Turns the passive cost metrics (`costs.rs`) into predictable guardrails:
//!
//! - [`check_budget`] compares the member's current-month estimated spend
//!   with their monthly budget and reports `ok` / `warning` (80%) /
//!   `critical` (100%).
//! - [`apply_budget_action`] maps that status plus the member's
//!   [`BudgetMode`] to what happens to one *scheduled routine*: run, run on
//!   the cheaper fallback route, or skip. Interactive owner chat never goes
//!   through this gate — the scheduler is the only caller — so a tripped
//!   breaker can never lock a member out of their own conversations.
//! - [`compute_route_roi`] aggregates the recorded `route_roi_metrics` rows
//!   per bot and per routine: cache-read tokens, latency p50/p95, failovers
//!   and estimated cost.
//! - [`tool_footprint_analysis`] estimates the prompt-token overhead of the
//!   tool packs a bot preloads and flags pack tools nobody called inside the
//!   lookback window, eligible for `strict_tools` pruning.
//!
//! Every function is UID-scoped: the acting `user_id` is always the first
//! argument and every query filters on it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{Result, SeraError};
use crate::runtime::Runtime;
use crate::store::Store;

/// What happens to scheduled background routines at 100% of the budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetMode {
    /// Warn only; nothing changes. The default.
    #[default]
    AlertOnly,
    /// Scheduled routines run on the configured cheaper fallback route.
    DowngradeRoutines,
    /// Non-critical scheduled routines are skipped while over budget.
    PauseRoutines,
}

impl BudgetMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            BudgetMode::AlertOnly => "alert_only",
            BudgetMode::DowngradeRoutines => "downgrade_routines",
            BudgetMode::PauseRoutines => "pause_routines",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "alert_only" => Ok(BudgetMode::AlertOnly),
            "downgrade_routines" => Ok(BudgetMode::DowngradeRoutines),
            "pause_routines" => Ok(BudgetMode::PauseRoutines),
            other => Err(SeraError::Validation(format!(
                "unknown budget mode {other:?}; expected alert_only, downgrade_routines or pause_routines"
            ))),
        }
    }
}

/// The cheaper route scheduled routines switch to at 100% under
/// `downgrade_routines`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackRoute {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl FallbackRoute {
    fn valid(&self) -> bool {
        let plain = |value: &str| {
            !value.trim().is_empty()
                && value.len() <= 120
                && !value.chars().any(|character| character.is_control())
        };
        plain(&self.provider) && plain(&self.model)
    }
}

/// One member's budget circuit-breaker policy (UID-scoped row).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetPolicy {
    pub user_id: String,
    pub mode: BudgetMode,
    /// Monthly budget in USD cents; 0 disables the breaker.
    pub monthly_budget_cents: i64,
    pub fallback_route: Option<FallbackRoute>,
    pub updated_at: String,
}

/// Payload accepted by `PUT /v1/budget`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetPolicyInput {
    pub mode: BudgetMode,
    /// Monthly budget in USD cents; 0 disables the breaker.
    pub monthly_budget_cents: i64,
    #[serde(default)]
    pub fallback_route: Option<FallbackRoute>,
}

impl BudgetPolicyInput {
    pub fn validate(&self) -> Result<()> {
        if !(0..=100_000_000).contains(&self.monthly_budget_cents) {
            return Err(SeraError::Validation(
                "the monthly budget must be 0-100000000 cents".into(),
            ));
        }
        if self.mode == BudgetMode::DowngradeRoutines
            && self
                .fallback_route
                .as_ref()
                .is_none_or(|route| !route.valid())
        {
            return Err(SeraError::Validation(
                "downgrade_routines needs a valid fallback route (provider and model)".into(),
            ));
        }
        if let Some(route) = &self.fallback_route
            && !route.valid()
        {
            return Err(SeraError::Validation(
                "the fallback route needs a provider and a model of 1-120 plain characters".into(),
            ));
        }
        Ok(())
    }
}

/// Where the current month's spend stands against the budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetStatus {
    Ok,
    /// At or past 80%: alert only.
    Warning,
    /// At or past 100%: the policy mode applies to scheduled routines.
    Critical,
}

/// The result of [`check_budget`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BudgetCheck {
    pub status: BudgetStatus,
    pub spent_cents: i64,
    pub budget_cents: i64,
    /// `spent / budget * 100`; 0 when no budget is set.
    pub percent: f64,
    pub mode: BudgetMode,
}

/// What the breaker does with one scheduled routine right now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "action")]
pub enum BudgetAction {
    /// Run the routine normally.
    Run,
    /// Run it on the policy's cheaper fallback route.
    Downgrade { route: FallbackRoute },
    /// Skip this occurrence (the routine stays enabled and resumes when the
    /// budget resets or the mode changes).
    Skip,
}

/// Compare the member's current-month estimated spend with their budget.
///
/// Spend is the same pay-per-token estimate `costs.rs` reports (plan
/// sign-ins cost nothing per token). The budget comes from the member's
/// `budget_policies` row; when no row exists yet, the legacy
/// `usage_budgets` monthly USD amount is honoured so members who set a
/// budget before 0.75.4 keep their alerts. A row with `monthly_budget_cents
/// = 0` explicitly disables the breaker.
pub fn check_budget(store: &Store, user_id: &str, now: DateTime<Utc>) -> Result<BudgetCheck> {
    let policy = store.get_budget_policy(user_id)?;
    let (mode, budget_cents) = match &policy {
        Some(policy) => (policy.mode, policy.monthly_budget_cents),
        None => {
            let legacy = store.monthly_budget(user_id)?.unwrap_or(0.0);
            (
                BudgetMode::AlertOnly,
                if legacy > 0.0 {
                    (legacy * 100.0).round() as i64
                } else {
                    0
                },
            )
        }
    };
    let spent_cents = if budget_cents > 0 {
        let report = store.cost_report(Some(user_id), crate::costs::month_start(now))?;
        (report.usd * 100.0).round() as i64
    } else {
        0
    };
    let (status, percent) = if budget_cents <= 0 {
        (BudgetStatus::Ok, 0.0)
    } else {
        let percent = spent_cents as f64 / budget_cents as f64 * 100.0;
        let status = if spent_cents >= budget_cents {
            BudgetStatus::Critical
        } else if spent_cents * 100 >= budget_cents * 80 {
            BudgetStatus::Warning
        } else {
            BudgetStatus::Ok
        };
        (status, percent)
    };
    Ok(BudgetCheck {
        status,
        spent_cents,
        budget_cents,
        percent,
        mode,
    })
}

/// Map a [`BudgetCheck`] plus the member's policy to the action for one
/// scheduled routine. `routine_critical` comes from the routine's
/// `config_json` (`"critical": true`); critical routines always run.
///
/// At 80% the action is always [`BudgetAction::Run`] — the warning is
/// surfaced by `GET /v1/budget` and the existing ops alert sweep, never by
/// blocking work. Interactive chat never reaches this function.
pub fn apply_budget_action(
    check: &BudgetCheck,
    policy: Option<&BudgetPolicy>,
    routine_critical: bool,
) -> BudgetAction {
    if check.status != BudgetStatus::Critical || check.budget_cents <= 0 {
        return BudgetAction::Run;
    }
    let Some(policy) = policy else {
        return BudgetAction::Run;
    };
    match policy.mode {
        BudgetMode::AlertOnly => BudgetAction::Run,
        BudgetMode::DowngradeRoutines => match &policy.fallback_route {
            Some(route) => BudgetAction::Downgrade {
                route: route.clone(),
            },
            None => BudgetAction::Run,
        },
        BudgetMode::PauseRoutines => {
            if routine_critical {
                BudgetAction::Run
            } else {
                BudgetAction::Skip
            }
        }
    }
}

/// One aggregated ROI row: a bot or a routine over the report period.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RouteRoiEntry {
    pub name: String,
    /// Distinct days with recorded activity.
    pub days: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub total_tokens: i64,
    pub latency_p50_ms: i64,
    pub latency_p95_ms: i64,
    pub failover_count: i64,
    pub cost_cents: i64,
    /// Cache-read tokens as a share of all recorded tokens (0-1).
    pub cache_hit_ratio: f64,
}

/// The ROI breakdown per bot and per routine.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RouteRoiReport {
    pub per_bot: Vec<RouteRoiEntry>,
    pub per_routine: Vec<RouteRoiEntry>,
}

/// Aggregate the recorded `route_roi_metrics` rows since `since` (inclusive,
/// RFC 3339) per bot and per routine. Latency percentiles are computed over
/// the raw per-call samples kept on each daily row, so they stay exact
/// across days.
pub fn compute_route_roi(
    store: &Store,
    user_id: &str,
    since: DateTime<Utc>,
) -> Result<RouteRoiReport> {
    let rows = store.route_roi_rows(user_id, &since.to_rfc3339())?;
    let mut per_bot: BTreeMap<String, RouteRoiAccum> = BTreeMap::new();
    let mut per_routine: BTreeMap<String, RouteRoiAccum> = BTreeMap::new();
    for row in &rows {
        per_bot
            .entry(row.bot_name.clone())
            .or_default()
            .add(row);
        if !row.routine_name.is_empty() {
            per_routine
                .entry(row.routine_name.clone())
                .or_default()
                .add(row);
        }
    }
    let finish = |name: String, accum: RouteRoiAccum| {
        // percentile() expects sorted input; samples arrive in row order.
        let mut samples = accum.samples;
        samples.sort_unstable();
        RouteRoiEntry {
            name,
            days: accum.days,
            cache_read_tokens: accum.cache_read_tokens,
            cache_write_tokens: accum.cache_write_tokens,
            total_tokens: accum.total_tokens,
            latency_p50_ms: crate::usage_insights::percentile(&samples, 50),
            latency_p95_ms: crate::usage_insights::percentile(&samples, 95),
            failover_count: accum.failover_count,
            cost_cents: accum.cost_cents,
            cache_hit_ratio: if accum.total_tokens > 0 {
                accum.cache_read_tokens as f64 / accum.total_tokens as f64
            } else {
                0.0
            },
        }
    };
    let mut report = RouteRoiReport {
        per_bot: per_bot
            .into_iter()
            .map(|(name, accum)| finish(name, accum))
            .collect(),
        per_routine: per_routine
            .into_iter()
            .map(|(name, accum)| finish(name, accum))
            .collect(),
    };
    // Leaderboard order: biggest spend first.
    report.per_bot.sort_by(|a, b| {
        b.cost_cents
            .cmp(&a.cost_cents)
            .then_with(|| a.name.cmp(&b.name))
    });
    report.per_routine.sort_by(|a, b| {
        b.cost_cents
            .cmp(&a.cost_cents)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(report)
}

#[derive(Default)]
struct RouteRoiAccum {
    days: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    total_tokens: i64,
    failover_count: i64,
    cost_cents: i64,
    samples: Vec<i64>,
}

impl RouteRoiAccum {
    fn add(&mut self, row: &crate::store_budget_policy::RouteRoiRow) {
        self.days += 1;
        self.cache_read_tokens += row.cache_read_tokens;
        self.cache_write_tokens += row.cache_write_tokens;
        self.total_tokens += row.total_tokens;
        self.failover_count += row.failover_count;
        self.cost_cents += row.cost_cents;
        self.samples.extend(row.latency_samples.iter().copied());
    }
}

/// One bot's preloaded tool-pack footprint.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BotFootprint {
    pub bot: String,
    pub strict_tools: bool,
    pub packs: Vec<String>,
    /// Tools the preloaded packs contribute (registered ones only).
    pub preloaded_tools: i64,
    /// Estimated prompt tokens the pack tool schemas add to every turn
    /// (serialized spec chars / 4, the same heuristic as the context meter).
    pub est_pack_tokens: i64,
    /// Pack tools with no completed call inside the lookback window.
    pub unused_tools: Vec<String>,
    /// `strict_tools` is off and at least one pack tool went unused: the bot
    /// is a pruning candidate.
    pub prunable: bool,
}

/// The tool-pack footprint advisor report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ToolFootprintReport {
    pub lookback_days: i64,
    pub bots: Vec<BotFootprint>,
}

/// Fallback per-tool token estimate when a pack tool has no registered spec
/// to measure (minimal gateways, tests). Production registers every pack
/// tool, so the measured estimate is used there.
const FALLBACK_TOKENS_PER_TOOL: i64 = 200;

/// Estimate each bot's preloaded-pack token overhead and flag pack tools
/// nobody called in `lookback_days` days, eligible for `strict_tools`
/// pruning. Read-only: it changes nothing.
pub fn tool_footprint_analysis(
    store: &Store,
    runtime: &Runtime,
    user_id: &str,
    lookback_days: i64,
) -> Result<ToolFootprintReport> {
    let lookback_days = lookback_days.clamp(1, 365);
    let since = (Utc::now() - chrono::Duration::days(lookback_days)).to_rfc3339();
    let fleet = runtime.fleet().load(user_id)?;
    let gateway = runtime.gateway();
    let mut bots = Vec::new();
    for (name, loaded) in fleet.iter() {
        let config = &loaded.config;
        if !config.enabled || config.packs.is_empty() {
            continue;
        }
        // Union of the tools the preloaded packs define.
        let mut pack_tools: BTreeSet<String> = BTreeSet::new();
        for pack_id in &config.packs {
            if let Some(pack) = crate::tool_packs::TOOL_PACKS
                .iter()
                .find(|pack| pack.id == pack_id)
            {
                for tool in pack.tools {
                    pack_tools.insert((*tool).to_owned());
                }
            }
        }
        if pack_tools.is_empty() {
            continue;
        }
        // Measured spec size when the tool is registered (chars/4, the same
        // heuristic as the context meter); the documented fallback otherwise.
        let names: Vec<String> = pack_tools.iter().cloned().collect();
        let specs = gateway.registry().tools_for(&names);
        let est_pack_tokens = pack_tools
            .iter()
            .map(|tool| {
                specs
                    .iter()
                    .find(|spec| &spec.name == tool)
                    .map(|spec| {
                        serde_json::to_string(spec)
                            .map_or(0, |text| text.len())
                            .div_ceil(4) as i64
                    })
                    .unwrap_or(FALLBACK_TOKENS_PER_TOOL)
            })
            .sum();
        let used = store.completed_tools_for_bot(user_id, name, &since)?;
        let unused_tools: Vec<String> = pack_tools
            .iter()
            .filter(|tool| !used.contains(*tool))
            .cloned()
            .collect();
        bots.push(BotFootprint {
            bot: name.clone(),
            strict_tools: config.strict_tools,
            packs: config.packs.clone(),
            preloaded_tools: pack_tools.len() as i64,
            est_pack_tokens,
            prunable: !config.strict_tools && !unused_tools.is_empty(),
            unused_tools,
        });
    }
    bots.sort_by(|a, b| b.est_pack_tokens.cmp(&a.est_pack_tokens));
    Ok(ToolFootprintReport {
        lookback_days,
        bots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Record `usd` dollars of estimated spend for `user_id` on `store`:
    /// each row is 1M input + 1M output tokens at 1 USD/M each = $2.
    fn add_spend(store: &Store, user_id: &str, usd: f64) {
        store
            .set_model_prices(&[crate::costs::ModelPrice {
                provider: "p".into(),
                model: "m".into(),
                input_per_m: 1.0,
                output_per_m: 1.0,
                cached_per_m: None,
            }])
            .unwrap();
        for _ in 0..(usd / 2.0).round() as i64 {
            store
                .record_audit(
                    user_id,
                    "model.used",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({"provider": "p", "model": "m",
                        "usage": {"prompt_tokens": 1_000_000, "completion_tokens": 1_000_000,
                                  "total_tokens": 2_000_000}})),
                )
                .unwrap();
        }
    }

    #[test]
    fn budget_thresholds_are_80_and_100_percent() {
        let store = Store::open_in_memory(8).unwrap();
        let admin = store.admin_user_id().unwrap();
        // No policy row and no legacy budget: breaker disabled.
        let check = check_budget(&store, &admin, Utc::now()).unwrap();
        assert_eq!(check.status, BudgetStatus::Ok);
        assert_eq!(check.budget_cents, 0);
        assert_eq!(check.percent, 0.0);

        // Legacy usage_budgets budget is honoured when no policy row exists.
        store.set_monthly_budget(&admin, Some(10.0)).unwrap();
        let check = check_budget(&store, &admin, Utc::now()).unwrap();
        assert_eq!(check.budget_cents, 1_000);
        assert_eq!(check.status, BudgetStatus::Ok);

        // $8 of $10 -> warning; $12 of $10 -> critical.
        add_spend(&store, &admin, 8.0);
        let check = check_budget(&store, &admin, Utc::now()).unwrap();
        assert_eq!(check.status, BudgetStatus::Warning);
        assert!((check.percent - 80.0).abs() < 1e-6);

        add_spend(&store, &admin, 4.0);
        let check = check_budget(&store, &admin, Utc::now()).unwrap();
        assert_eq!(check.status, BudgetStatus::Critical);

        // A policy row overrides the legacy budget; 0 cents disables it.
        store
            .set_budget_policy(
                &admin,
                &BudgetPolicyInput {
                    mode: BudgetMode::PauseRoutines,
                    monthly_budget_cents: 0,
                    fallback_route: None,
                },
            )
            .unwrap();
        let check = check_budget(&store, &admin, Utc::now()).unwrap();
        assert_eq!(check.status, BudgetStatus::Ok);
        assert_eq!(check.budget_cents, 0);
        assert_eq!(check.mode, BudgetMode::PauseRoutines);
    }

    #[test]
    fn policy_modes_map_to_actions_at_100_percent() {
        let store = Store::open_in_memory(8).unwrap();
        let admin = store.admin_user_id().unwrap();
        let route = FallbackRoute {
            provider: "cheap".into(),
            model: "small".into(),
            account: None,
        };
        let mut check = BudgetCheck {
            status: BudgetStatus::Critical,
            spent_cents: 1_000,
            budget_cents: 1_000,
            percent: 100.0,
            mode: BudgetMode::AlertOnly,
        };

        // Alert only: always run.
        let policy = BudgetPolicy {
            user_id: admin.clone(),
            mode: BudgetMode::AlertOnly,
            monthly_budget_cents: 1_000,
            fallback_route: Some(route.clone()),
            updated_at: String::new(),
        };
        assert_eq!(
            apply_budget_action(&check, Some(&policy), false),
            BudgetAction::Run
        );

        // Downgrade: run on the fallback route; without one, run normally.
        let policy = BudgetPolicy {
            mode: BudgetMode::DowngradeRoutines,
            ..policy.clone()
        };
        assert_eq!(
            apply_budget_action(&check, Some(&policy), false),
            BudgetAction::Downgrade {
                route: route.clone()
            }
        );
        let no_route = BudgetPolicy {
            fallback_route: None,
            ..policy.clone()
        };
        assert_eq!(
            apply_budget_action(&check, Some(&no_route), false),
            BudgetAction::Run
        );

        // Pause: skip non-critical routines, never critical ones.
        let policy = BudgetPolicy {
            mode: BudgetMode::PauseRoutines,
            ..policy.clone()
        };
        assert_eq!(
            apply_budget_action(&check, Some(&policy), false),
            BudgetAction::Skip
        );
        assert_eq!(
            apply_budget_action(&check, Some(&policy), true),
            BudgetAction::Run
        );

        // Below 100% nothing changes, whatever the mode.
        check.status = BudgetStatus::Warning;
        assert_eq!(
            apply_budget_action(&check, Some(&policy), false),
            BudgetAction::Run
        );
        check.status = BudgetStatus::Ok;
        assert_eq!(
            apply_budget_action(&check, Some(&policy), false),
            BudgetAction::Run
        );
        // No policy row at all: run.
        check.status = BudgetStatus::Critical;
        assert_eq!(apply_budget_action(&check, None, false), BudgetAction::Run);
    }

    #[test]
    fn policy_input_validation() {
        let good = BudgetPolicyInput {
            mode: BudgetMode::DowngradeRoutines,
            monthly_budget_cents: 5_000,
            fallback_route: Some(FallbackRoute {
                provider: "p".into(),
                model: "m".into(),
                account: None,
            }),
        };
        assert!(good.validate().is_ok());
        // Downgrade without a fallback route is rejected.
        let bad = BudgetPolicyInput {
            fallback_route: None,
            ..good.clone()
        };
        assert!(bad.validate().is_err());
        // Negative and huge budgets are rejected.
        let bad = BudgetPolicyInput {
            monthly_budget_cents: -1,
            ..good.clone()
        };
        assert!(bad.validate().is_err());
        let bad = BudgetPolicyInput {
            monthly_budget_cents: 100_000_001,
            ..good.clone()
        };
        assert!(bad.validate().is_err());
        assert!(BudgetMode::parse("pause_routines").is_ok());
        assert!(BudgetMode::parse("yolo").is_err());
    }

    #[test]
    fn route_roi_aggregates_per_bot_and_per_routine_with_member_isolation() {
        let store = Store::open_in_memory(8).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = store
            .create_user("roi-member", "m@example.example", "M")
            .unwrap()
            .id;
        for (bot, routine, latency, cost) in [
            ("main", "", 100, 5),
            ("main", "", 300, 5),
            ("main", "morning_brief", 250, 7),
            ("writer", "", 500, 2),
        ] {
            store
                .record_route_roi_sample(&crate::store_budget_policy::RouteRoiSample {
                    user_id: admin.clone(),
                    bot_name: bot.into(),
                    routine_name: routine.into(),
                    cache_read_tokens: 100,
                    cache_write_tokens: 0,
                    total_tokens: 1_000,
                    latency_ms: latency,
                    cost_cents: cost,
                })
                .unwrap();
        }
        store
            .record_route_roi_failover(&admin, "main", "morning_brief")
            .unwrap();
        // Another member's rows never leak into the admin's report.
        store
            .record_route_roi_sample(&crate::store_budget_policy::RouteRoiSample {
                user_id: member.clone(),
                bot_name: "main".into(),
                routine_name: String::new(),
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 999,
                latency_ms: 1,
                cost_cents: 99,
            })
            .unwrap();

        let since = Utc::now() - chrono::Duration::days(1);
        let report = compute_route_roi(&store, &admin, since).unwrap();
        let main = report
            .per_bot
            .iter()
            .find(|entry| entry.name == "main")
            .unwrap();
        assert_eq!(main.total_tokens, 3_000);
        assert_eq!(main.cache_read_tokens, 300);
        assert_eq!(main.cost_cents, 17);
        // Samples [100, 300, 250] sort to [100, 250, 300].
        assert_eq!(main.latency_p50_ms, 250);
        assert_eq!(main.latency_p95_ms, 300);
        assert_eq!(main.failover_count, 1);
        assert!((main.cache_hit_ratio - 0.1).abs() < 1e-9);
        // The routine section only carries rows that name a routine.
        assert_eq!(report.per_routine.len(), 1);
        let brief = &report.per_routine[0];
        assert_eq!(brief.name, "morning_brief");
        assert_eq!(brief.cost_cents, 7);
        assert_eq!(brief.latency_p50_ms, 250);
        assert_eq!(brief.failover_count, 1);
        // Leaderboard order: biggest spend first.
        assert_eq!(report.per_bot[0].name, "main");

        let member_report = compute_route_roi(&store, &member, since).unwrap();
        assert_eq!(member_report.per_bot.len(), 1);
        assert_eq!(member_report.per_bot[0].total_tokens, 999);
        assert!(member_report.per_routine.is_empty());
    }
}
