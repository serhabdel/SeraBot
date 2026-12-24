//! Usage insights (0.67): the data behind the Usage tab's Channels, Tunnel,
//! Models and Server load cards, from `GET /v1/usage/insights`. Pure helpers
//! here are shared by the UI and covered by tests; the fetch runs on a short
//! worker thread like the relay card's.

use serde::Deserialize;

use crate::api::ApiClient;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ChannelUsage {
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub turns: i64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub last_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TunnelDay {
    #[serde(default)]
    pub day: String,
    #[serde(default)]
    pub tunnels: i64,
    #[serde(default)]
    pub bytes_to_provider: i64,
    #[serde(default)]
    pub bytes_from_provider: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TunnelHost {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub tunnels: i64,
    #[serde(default)]
    pub bytes: i64,
    #[serde(default)]
    pub avg_seconds: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TunnelUsage {
    #[serde(default)]
    pub tunnels: i64,
    #[serde(default)]
    pub bytes_to_provider: i64,
    #[serde(default)]
    pub bytes_from_provider: i64,
    #[serde(default)]
    pub per_day: Vec<TunnelDay>,
    #[serde(default)]
    pub per_host: Vec<TunnelHost>,
    #[serde(default)]
    pub relayed_calls: i64,
    #[serde(default)]
    pub total_calls: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ModelHealth {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub calls: i64,
    #[serde(default)]
    pub avg_latency_ms: i64,
    #[serde(default)]
    pub p95_latency_ms: i64,
    #[serde(default)]
    pub relayed_calls: i64,
    #[serde(default)]
    pub failovers: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ResourceSample {
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub cpu_percent: f32,
    #[serde(default)]
    pub memory_percent: f32,
    #[serde(default)]
    pub process_rss_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Insights {
    #[serde(default)]
    pub days: u32,
    #[serde(default)]
    pub channels: Vec<ChannelUsage>,
    #[serde(default)]
    pub tunnel: TunnelUsage,
    #[serde(default)]
    pub relay_online: bool,
    #[serde(default)]
    pub models: Vec<ModelHealth>,
    /// Admin only; `None` for members.
    #[serde(default)]
    pub resources: Option<Vec<ResourceSample>>,
}

/// `GET /v1/usage/insights` on a fresh client (blocking).
pub fn fetch(
    credentials: &crate::worker::Credentials,
    days: u32,
    everyone: bool,
) -> Result<Insights, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())?
        .usage_insights(days.clamp(1, 90), everyone)
        .map_err(|error| error.to_string())
}

/// What a channel is called on the card, and its icon.
pub fn channel_label(channel: &str) -> (&'static str, &'static str) {
    match channel {
        "desktop" => ("This PC app", "grid"),
        "mobile" => ("Phone app", "user"),
        "telegram" => ("Telegram", "send"),
        "whatsapp" => ("WhatsApp", "chat"),
        "app" => ("App (before 0.67)", "chat"),
        "api" => ("API and scripts", "code"),
        _ => ("Schedules and watches", "refresh"),
    }
}

/// Whole-number share of `part` in `total`, 0 when there is no total.
pub fn share_percent(part: i64, total: i64) -> u32 {
    if total <= 0 || part <= 0 {
        return 0;
    }
    ((part as f64 * 100.0 / total as f64).round() as u32).min(100)
}

/// Readable byte size: B, KB, MB or GB.
pub fn human_bytes(bytes: i64) -> String {
    let bytes = bytes.max(0) as f64;
    const KB: f64 = 1024.0;
    if bytes >= KB * KB * KB {
        format!("{:.1} GB", bytes / (KB * KB * KB))
    } else if bytes >= KB * KB {
        format!("{:.1} MB", bytes / (KB * KB))
    } else if bytes >= KB {
        format!("{:.0} KB", bytes / KB)
    } else {
        format!("{bytes:.0} B")
    }
}

/// Readable latency: "850 ms" or "2.4 s".
pub fn human_latency(ms: i64) -> String {
    if ms <= 0 {
        "\u{2014}".into()
    } else if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

/// SVG `points` for a sparkline of `values` (0..=100) in a `width` x
/// `height` box; empty when fewer than two values.
pub fn sparkline_points(values: &[f32], width: f32, height: f32) -> String {
    if values.len() < 2 {
        return String::new();
    }
    let step = width / (values.len() - 1) as f32;
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let y = height - (value.clamp(0.0, 100.0) / 100.0) * height;
            format!("{:.1},{:.1}", index as f32 * step, y)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Bar heights (percent of the busiest day) for the tunnel chart.
pub fn tunnel_bars(days: &[TunnelDay]) -> Vec<(String, i64, u32)> {
    let peak = days
        .iter()
        .map(|day| day.bytes_to_provider + day.bytes_from_provider)
        .max()
        .unwrap_or(0);
    days.iter()
        .map(|day| {
            let bytes = day.bytes_to_provider + day.bytes_from_provider;
            let height = if peak > 0 {
                ((bytes as f64 * 100.0 / peak as f64).round() as u32).max(2)
            } else {
                0
            };
            (day.day.clone(), bytes, height)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Budget circuit breakers & route ROI (0.75.4, pillar 4)
// ---------------------------------------------------------------------------

/// What the breaker does at 100% of the monthly budget.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BudgetMode {
    /// Warn only; nothing changes.
    #[default]
    AlertOnly,
    /// Scheduled routines run on the configured cheaper fallback route.
    DowngradeRoutines,
    /// Non-critical scheduled routines are skipped while over budget.
    PauseRoutines,
}

impl BudgetMode {
    /// The label shown on the policy switch.
    pub fn label(&self) -> &'static str {
        match self {
            BudgetMode::AlertOnly => "Alert only",
            BudgetMode::DowngradeRoutines => "Downgrade routines",
            BudgetMode::PauseRoutines => "Pause routines",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            BudgetMode::AlertOnly => "alert_only",
            BudgetMode::DowngradeRoutines => "downgrade_routines",
            BudgetMode::PauseRoutines => "pause_routines",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "alert_only" => Some(BudgetMode::AlertOnly),
            "downgrade_routines" => Some(BudgetMode::DowngradeRoutines),
            "pause_routines" => Some(BudgetMode::PauseRoutines),
            _ => None,
        }
    }
}

/// Where the month's spend stands against the budget.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BudgetStatus {
    #[default]
    Ok,
    Warning,
    Critical,
}

impl BudgetStatus {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ok" => Some(BudgetStatus::Ok),
            "warning" => Some(BudgetStatus::Warning),
            "critical" => Some(BudgetStatus::Critical),
            _ => None,
        }
    }

    /// The chip tone for the status banner.
    pub fn tone(&self) -> crate::theme::Tone {
        match self {
            BudgetStatus::Ok => crate::theme::Tone::Ok,
            BudgetStatus::Warning => crate::theme::Tone::Warn,
            BudgetStatus::Critical => crate::theme::Tone::Danger,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            BudgetStatus::Ok => "Within budget",
            BudgetStatus::Warning => "Near budget (80%)",
            BudgetStatus::Critical => "Budget reached (100%)",
        }
    }
}

/// The cheaper route scheduled routines switch to under `downgrade_routines`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct FallbackRoute {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub account: Option<String>,
}

/// The member's saved budget policy (`policy` in the budget envelope).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BudgetPolicy {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub mode: BudgetMode,
    #[serde(default)]
    pub monthly_budget_cents: i64,
    #[serde(default)]
    pub fallback_route: Option<FallbackRoute>,
    #[serde(default)]
    pub updated_at: String,
}

/// `GET /v1/budget` envelope.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct BudgetEnvelope {
    #[serde(default)]
    pub status: BudgetStatus,
    #[serde(default)]
    pub spent_cents: i64,
    #[serde(default)]
    pub budget_cents: i64,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub mode: BudgetMode,
    #[serde(default)]
    pub policy: Option<BudgetPolicy>,
}

/// The body `PUT /v1/budget` accepts.
#[derive(Clone, Debug, serde::Serialize)]
pub struct BudgetPolicyInput {
    pub mode: &'static str,
    pub monthly_budget_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_route: Option<FallbackRouteBody>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FallbackRouteBody {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// One leaderboard row: a bot or a routine over the report period.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RouteRoiEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub days: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub latency_p50_ms: i64,
    #[serde(default)]
    pub latency_p95_ms: i64,
    #[serde(default)]
    pub failover_count: i64,
    #[serde(default)]
    pub cost_cents: i64,
    #[serde(default)]
    pub cache_hit_ratio: f64,
}

/// `GET /v1/analytics/route-roi` envelope.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RouteRoiReport {
    #[serde(default)]
    pub days: i64,
    #[serde(default)]
    pub per_bot: Vec<RouteRoiEntry>,
    #[serde(default)]
    pub per_routine: Vec<RouteRoiEntry>,
}

/// One bot's preloaded tool-pack footprint.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BotFootprint {
    #[serde(default)]
    pub bot: String,
    #[serde(default)]
    pub strict_tools: bool,
    #[serde(default)]
    pub packs: Vec<String>,
    #[serde(default)]
    pub preloaded_tools: i64,
    #[serde(default)]
    pub est_pack_tokens: i64,
    #[serde(default)]
    pub unused_tools: Vec<String>,
    #[serde(default)]
    pub prunable: bool,
}

/// `GET /v1/analytics/tool-footprint` envelope.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ToolFootprintReport {
    #[serde(default)]
    pub lookback_days: i64,
    #[serde(default)]
    pub bots: Vec<BotFootprint>,
}

/// One synthetic check in a route canary report.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CanaryCheck {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub skipped: bool,
    #[serde(default)]
    pub detail: String,
}

/// `POST /v1/providers/{id}/canary` response.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CanaryReport {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub checks: Vec<CanaryCheck>,
}

/// `GET /v1/budget` on a fresh client (blocking).
pub fn fetch_budget(credentials: &crate::worker::Credentials) -> Result<BudgetEnvelope, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())?
        .budget()
        .map_err(|error| error.to_string())
}

/// `PUT /v1/budget` on a fresh client (blocking).
pub fn save_budget(
    credentials: &crate::worker::Credentials,
    input: &BudgetPolicyInput,
) -> Result<BudgetEnvelope, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())?
        .save_budget(input)
        .map_err(|error| error.to_string())
}

/// `GET /v1/analytics/route-roi` on a fresh client (blocking).
pub fn fetch_route_roi(
    credentials: &crate::worker::Credentials,
    days: u32,
) -> Result<RouteRoiReport, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())?
        .route_roi(days.clamp(1, 365))
        .map_err(|error| error.to_string())
}

/// `GET /v1/analytics/tool-footprint` on a fresh client (blocking).
pub fn fetch_tool_footprint(
    credentials: &crate::worker::Credentials,
    days: u32,
) -> Result<ToolFootprintReport, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())?
        .tool_footprint(days.clamp(1, 365))
        .map_err(|error| error.to_string())
}

/// `POST /v1/providers/{id}/canary` on a fresh client (blocking).
pub fn run_provider_canary(
    credentials: &crate::worker::Credentials,
    provider_id: &str,
    model: Option<&str>,
) -> Result<CanaryReport, String> {
    ApiClient::new(credentials.endpoint.clone(), credentials.token.clone())
        .map_err(|error| error.to_string())?
        .provider_canary(provider_id, model)
        .map_err(|error| error.to_string())
}

/// Dollars and cents: 1234 -> "$12.34"; negative and zero keep their sign.
pub fn format_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}${}.{:02}", abs / 100, abs % 100)
}

/// Whole-number percent of budget spent, capped at 999 for display.
pub fn budget_percent(spent_cents: i64, budget_cents: i64) -> u32 {
    if budget_cents <= 0 || spent_cents <= 0 {
        return 0;
    }
    ((spent_cents as f64 * 100.0 / budget_cents as f64).round() as u32).min(999)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insights_parse_with_missing_fields() {
        let parsed: Insights = serde_json::from_str(
            r#"{"days":7,"channels":[{"channel":"mobile","turns":3}],"resources":null}"#,
        )
        .unwrap();
        assert_eq!(parsed.channels[0].turns, 3);
        assert!(parsed.resources.is_none());
        assert_eq!(parsed.tunnel.tunnels, 0);
    }

    #[test]
    fn labels_and_shares() {
        assert_eq!(channel_label("mobile").0, "Phone app");
        assert_eq!(channel_label("automation").0, "Schedules and watches");
        assert_eq!(share_percent(1, 3), 33);
        assert_eq!(share_percent(5, 0), 0);
        assert_eq!(share_percent(9, 4), 100);
    }

    #[test]
    fn sizes_and_latency_read_well() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2 KB");
        assert_eq!(human_bytes(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(human_latency(0), "\u{2014}");
        assert_eq!(human_latency(850), "850 ms");
        assert_eq!(human_latency(2400), "2.4 s");
    }

    #[test]
    fn sparkline_spans_the_box() {
        assert!(sparkline_points(&[50.0], 100.0, 20.0).is_empty());
        assert_eq!(
            sparkline_points(&[0.0, 100.0, 50.0], 100.0, 20.0),
            "0.0,20.0 50.0,0.0 100.0,10.0"
        );
    }

    #[test]
    fn tunnel_bars_scale_to_the_busiest_day() {
        let days = vec![
            TunnelDay {
                day: "2026-11-19".into(),
                tunnels: 1,
                bytes_to_provider: 100,
                bytes_from_provider: 100,
            },
            TunnelDay {
                day: "2026-11-20".into(),
                tunnels: 1,
                bytes_to_provider: 1,
                bytes_from_provider: 0,
            },
        ];
        let bars = tunnel_bars(&days);
        assert_eq!(bars[0].2, 100);
        assert_eq!(bars[1].2, 2);
    }

    #[test]
    fn budget_models_parse_with_missing_fields() {
        let parsed: BudgetEnvelope = serde_json::from_str(
            r#"{"status":"warning","spent_cents":800,"budget_cents":1000,"percent":80.0,
                "mode":"pause_routines","policy":{"mode":"pause_routines","monthly_budget_cents":1000}}"#,
        )
        .unwrap();
        assert_eq!(parsed.status, BudgetStatus::Warning);
        assert_eq!(parsed.mode, BudgetMode::PauseRoutines);
        let policy = parsed.policy.unwrap();
        assert_eq!(policy.monthly_budget_cents, 1_000);
        assert!(policy.fallback_route.is_none());
        // Missing fields default instead of failing.
        let empty: BudgetEnvelope = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.status, BudgetStatus::Ok);
        assert!(empty.policy.is_none());
        let roi: RouteRoiReport =
            serde_json::from_str(r#"{"per_bot":[{"name":"main","cost_cents":5}]}"#).unwrap();
        assert_eq!(roi.per_bot.len(), 1);
        assert_eq!(roi.per_bot[0].name, "main");
        assert_eq!(roi.per_bot[0].total_tokens, 0);
        assert!(roi.per_routine.is_empty());
        let canary: CanaryReport = serde_json::from_str(
            r#"{"provider":"default","model":"m","passed":true,
                "checks":[{"name":"boundary","passed":true},{"name":"prompt_adherence","skipped":true}]}"#,
        )
        .unwrap();
        assert!(canary.passed);
        assert_eq!(canary.checks.len(), 2);
        assert!(canary.checks[1].skipped);
    }

    #[test]
    fn budget_labels_and_formats_read_well() {
        assert_eq!(BudgetMode::AlertOnly.label(), "Alert only");
        assert_eq!(BudgetMode::DowngradeRoutines.label(), "Downgrade routines");
        assert_eq!(BudgetMode::PauseRoutines.label(), "Pause routines");
        assert_eq!(
            BudgetMode::parse("downgrade_routines"),
            Some(BudgetMode::DowngradeRoutines)
        );
        assert_eq!(BudgetMode::parse("yolo"), None);
        assert_eq!(
            BudgetStatus::parse("critical"),
            Some(BudgetStatus::Critical)
        );
        assert_eq!(BudgetStatus::parse("nope"), None);
        assert_eq!(BudgetStatus::Ok.tone(), crate::theme::Tone::Ok);
        assert_eq!(BudgetStatus::Warning.tone(), crate::theme::Tone::Warn);
        assert_eq!(BudgetStatus::Critical.tone(), crate::theme::Tone::Danger);
        assert_eq!(format_cents(0), "$0.00");
        assert_eq!(format_cents(5), "$0.05");
        assert_eq!(format_cents(1234), "$12.34");
        assert_eq!(format_cents(-1234), "-$12.34");
        assert_eq!(budget_percent(0, 1000), 0);
        assert_eq!(budget_percent(500, 0), 0);
        assert_eq!(budget_percent(800, 1000), 80);
        assert_eq!(budget_percent(1200, 1000), 120);
    }
}
