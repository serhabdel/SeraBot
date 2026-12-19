//! Usage insights cards (0.67): where turns come from (PC, phone, Telegram,
//! WhatsApp, schedules), what the desktop tunnel carried, how each model
//! performs (latency, failovers, share relayed) and, for the owner, the
//! server's load over the last 24 hours. Data: `GET /v1/usage/insights`.

use dioxus::prelude::*;

use crate::ui::{Icon, human_provider};
use crate::ui_usage::group_digits;
use crate::ui_widgets::StatusChip;
use serabot_desktop::session::Session;
use serabot_desktop::theme::Tone;
use serabot_desktop::usage_insights::{
    self as insights, BudgetEnvelope, BudgetMode, BudgetPolicyInput, FallbackRouteBody, Insights,
    RouteRoiReport, ToolFootprintReport, budget_percent, channel_label, fetch_budget,
    fetch_route_roi, fetch_tool_footprint, format_cents, human_bytes, human_latency, save_budget,
    share_percent, sparkline_points, tunnel_bars,
};

const SPARK_W: f32 = 280.0;
const SPARK_H: f32 = 48.0;

async fn load(session: Signal<Session>, days: u32) -> Result<Insights, String> {
    let Some(credentials) = session.read().credentials.clone() else {
        return Err("Not connected to the server.".into());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("serabot-usage-insights".into())
        .spawn(move || {
            let _ = tx.send(insights::fetch(&credentials, days, false));
        });
    if spawned.is_err() {
        return Err("Could not start the request.".into());
    }
    rx.await
        .unwrap_or_else(|_| Err("The request was interrupted.".into()))
}

#[component]
pub fn UsageInsights(session: Signal<Session>, days: u32) -> Element {
    let mut data = use_signal(|| Option::<Insights>::None);
    let mut error = use_signal(|| Option::<String>::None);
    let mut loaded_for = use_signal(|| 0u32);
    if loaded_for() != days {
        loaded_for.set(days);
        spawn(async move {
            match load(session, days.min(90)).await {
                Ok(value) => {
                    error.set(None);
                    data.set(Some(value));
                }
                Err(message) => error.set(Some(message)),
            }
        });
    }
    let Some(current) = data() else {
        return rsx! {
            section { class: "usage-section",
                div { class: "page-section-head",
                    div {
                        h2 { class: "usage-section-title", "Insights & Relay" }
                        p { class: "usage-section-sub", "Channels, the PC tunnel, model speed and server load." }
                    }
                }
                if let Some(message) = error() {
                    div { class: "card usage-card insights-card",
                        p { class: "tiny", role: "alert", "Insights could not be loaded: {message}" }
                    }
                } else {
                    div { class: "usage-hero-grid", role: "status", "aria-busy": "true", "aria-label": "Loading insights",
                        for n in 0..3 {
                            div { key: "{n}", class: "usage-card skeleton usage-skeleton", " " }
                        }
                    }
                }
            }
        };
    };
    let total_turns: i64 = current.channels.iter().map(|row| row.turns).sum();
    let channels: Vec<(String, &'static str, &'static str, i64, i64, u32)> = current
        .channels
        .iter()
        .map(|row| {
            let (label, icon) = channel_label(&row.channel);
            (
                row.channel.clone(),
                label,
                icon,
                row.turns,
                row.tokens,
                share_percent(row.turns, total_turns),
            )
        })
        .collect();
    let tunnel = current.tunnel.clone();
    let bars = tunnel_bars(&tunnel.per_day);
    let relayed_share = share_percent(tunnel.relayed_calls, tunnel.total_calls);
    let models = current.models.clone();
    let resources = current.resources.clone();
    rsx! {
        section { class: "usage-section",
            div { class: "page-section-head",
                div {
                    h2 { class: "usage-section-title", "Insights & Relay" }
                    p { class: "usage-section-sub", "Channels, the PC tunnel, model speed and server load over {days.min(90)} days." }
                }
            }
            div { class: "insights-grid",
                div { class: "card usage-card insights-card",
                    div { class: "card-head",
                        h3 { class: "card-title", "Where you talk to your bots" }
                        span { class: "page-count", "{group_digits(total_turns)} turns" }
                    }
                    if channels.is_empty() {
                        p { class: "tiny", "No turns in this period." }
                    } else {
                        div { class: "insights-stack", role: "img", "aria-label": "Share of turns per channel",
                            for (key, label, _icon, turns, _tokens, share) in channels.clone() {
                                div {
                                    key: "{key}",
                                    class: "insights-stack-seg ch-{key}",
                                    style: "flex-grow: {turns.max(1)};",
                                    title: "{label}: {share}%",
                                }
                            }
                        }
                        div { class: "cat-list",
                            for (key, label, icon, turns, tokens, share) in channels {
                                div { key: "{key}", class: "cat-row insights-row",
                                    span { class: "cat-label insights-label",
                                        span { class: "insights-dot ch-{key}" }
                                        Icon { name: icon, size: 14 }
                                        "{label}"
                                    }
                                    div { class: "meter", div { class: "meter-fill ch-{key}", style: "width: {share}%;" } }
                                    span { class: "cat-size", title: "{group_digits(tokens)} tokens", "{group_digits(turns)} \u{b7} {share}%" }
                                }
                            }
                        }
                    }
                }
                div { class: "card usage-card insights-card",
                    div { class: "card-head",
                        h3 { class: "card-title", "PC tunnel" }
                        if current.relay_online {
                            StatusChip { tone: Tone::Ok, text: "Relaying".to_string() }
                        } else {
                            StatusChip { tone: Tone::Muted, text: "Not relaying".to_string() }
                        }
                    }
                    div { class: "insights-kpis",
                        div { class: "insights-kpi",
                            span { class: "stat-tile-value", "{relayed_share}%" }
                            span { class: "stat-tile-label", "Model calls via this PC" }
                            span { class: "stat-tile-sub", "{group_digits(tunnel.relayed_calls)} of {group_digits(tunnel.total_calls)}" }
                        }
                        div { class: "insights-kpi",
                            span { class: "stat-tile-value", "{human_bytes(tunnel.bytes_from_provider)}" }
                            span { class: "stat-tile-label", "Downloaded" }
                            span { class: "stat-tile-sub", "{human_bytes(tunnel.bytes_to_provider)} sent \u{b7} {group_digits(tunnel.tunnels)} tunnels" }
                        }
                    }
                    if bars.is_empty() {
                        p { class: "tiny", "Nothing went through this PC in this period. Turn it on under Settings \u{2192} Local folders." }
                    } else {
                        div { class: "usage-chart insights-mini-chart", role: "img", "aria-label": "Tunnel traffic per day",
                            for (index, (day, bytes, height)) in bars.into_iter().enumerate() {
                                div { key: "{day}", class: "usage-bar-col", title: "{day}: {human_bytes(bytes)}",
                                    div { class: "usage-bar", style: "height: {height}%; --bar-delay: {index.min(40) * 12}ms;" }
                                }
                            }
                        }
                        div { class: "cat-list",
                            for host in tunnel.per_host.iter().take(5).cloned() {
                                div { key: "{host.host}", class: "cat-row",
                                    span { class: "cat-label", "{host.host}" }
                                    span { class: "tiny", "{group_digits(host.tunnels)} tunnels \u{b7} ~{host.avg_seconds} s" }
                                    span { class: "cat-size", "{human_bytes(host.bytes)}" }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "card usage-card insights-card",
                div { class: "card-head",
                    h3 { class: "card-title", "Model speed and reliability" }
                    span { class: "page-count", "{models.len()} models" }
                }
                if models.is_empty() {
                    p { class: "tiny", "No model calls in this period." }
                } else {
                    div { class: "usage-table-wrap",
                        table { class: "usage-table insights-table",
                            thead {
                                tr {
                                    th { scope: "col", "Model" }
                                    th { scope: "col", class: "num", "Calls" }
                                    th { scope: "col", class: "num", "Average" }
                                    th { scope: "col", class: "num", "Slowest 5%" }
                                    th { scope: "col", class: "num", "Via PC" }
                                    th { scope: "col", class: "num", "Failovers" }
                                }
                            }
                            tbody {
                                for row in models {
                                    tr { key: "{row.provider}/{row.model}",
                                        td {
                                            span { class: "insights-model", "{row.model}" }
                                            span { class: "tiny", " {human_provider(&row.provider)}" }
                                        }
                                        td { class: "num", "{group_digits(row.calls)}" }
                                        td { class: "num", "{human_latency(row.avg_latency_ms)}" }
                                        td { class: "num", "{human_latency(row.p95_latency_ms)}" }
                                        td { class: "num", "{share_percent(row.relayed_calls, row.calls)}%" }
                                        td { class: if row.failovers > 0 { "num warn-text" } else { "num" }, "{group_digits(row.failovers)}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            BudgetPolicyCard { session }
            RouteRoiCard { session, days }
            if let Some(samples) = resources {
                ServerLoadCard { samples }
            }
        }
    }
}

#[component]
fn ServerLoadCard(samples: Vec<insights::ResourceSample>) -> Element {
    let cpu: Vec<f32> = samples.iter().map(|s| s.cpu_percent).collect();
    let memory: Vec<f32> = samples.iter().map(|s| s.memory_percent).collect();
    let cpu_points = sparkline_points(&cpu, SPARK_W, SPARK_H);
    let memory_points = sparkline_points(&memory, SPARK_W, SPARK_H);
    let peak_cpu = cpu.iter().copied().fold(0.0f32, f32::max);
    let last_cpu = cpu.last().copied().unwrap_or(0.0);
    let last_memory = memory.last().copied().unwrap_or(0.0);
    let rss = samples.last().map(|s| s.process_rss_bytes).unwrap_or(0);
    let hours = samples.len() as f32 * 5.0 / 60.0;
    rsx! {
        div { class: "card usage-card insights-card",
            div { class: "card-head",
                h3 { class: "card-title", "Server load" }
                span { class: "page-count", "last {hours:.0} h \u{b7} owner only" }
            }
            if cpu_points.is_empty() {
                p { class: "tiny", "Sampling every 5 minutes since the server started. Check back soon." }
            } else {
                div { class: "insights-sparks",
                    div { class: "insights-spark",
                        div { class: "insights-spark-head",
                            span { class: "stat-tile-label", "CPU" }
                            span { class: "stat-tile-sub", "now {last_cpu:.0}% \u{b7} peak {peak_cpu:.0}%" }
                        }
                        svg { class: "spark spark-cpu", view_box: "0 0 {SPARK_W} {SPARK_H}", preserve_aspect_ratio: "none", role: "img", "aria-label": "CPU over time",
                            polyline { points: "{cpu_points}", fill: "none" }
                        }
                    }
                    div { class: "insights-spark",
                        div { class: "insights-spark-head",
                            span { class: "stat-tile-label", "Memory" }
                            span { class: "stat-tile-sub", "now {last_memory:.0}% \u{b7} SeraBot {human_bytes(rss as i64)}" }
                        }
                        svg { class: "spark spark-mem", view_box: "0 0 {SPARK_W} {SPARK_H}", preserve_aspect_ratio: "none", role: "img", "aria-label": "Memory over time",
                            polyline { points: "{memory_points}", fill: "none" }
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Budget circuit breakers & route ROI (0.75.4, pillar 4)
// ---------------------------------------------------------------------------

/// Run one blocking fetch on a worker thread, like `load` above.
pub(crate) async fn load_with<T: Send + 'static>(
    session: Signal<Session>,
    name: &'static str,
    fetch: impl FnOnce(&serabot_desktop::worker::Credentials) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let Some(credentials) = session.read().credentials.clone() else {
        return Err("Not connected to the server.".into());
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = tx.send(fetch(&credentials));
        });
    if spawned.is_err() {
        return Err("Could not start the request.".into());
    }
    rx.await
        .unwrap_or_else(|_| Err("The request was interrupted.".into()))
}

/// The budget policy card: current status, the mode switch, the monthly
/// budget and the fallback route. Interactive chat always stays available;
/// the breaker only ever gates scheduled routines.
#[component]
pub fn BudgetPolicyCard(session: Signal<Session>) -> Element {
    let mut envelope = use_signal(|| Option::<BudgetEnvelope>::None);
    let mut load_error = use_signal(|| Option::<String>::None);
    let mut loaded = use_signal(|| false);
    let mut mode = use_signal(|| BudgetMode::AlertOnly);
    let mut budget_dollars = use_signal(String::new);
    let mut fb_provider = use_signal(String::new);
    let mut fb_model = use_signal(String::new);
    let mut form_error = use_signal(|| Option::<String>::None);
    let mut saving = use_signal(|| false);

    if !loaded() {
        loaded.set(true);
        spawn(async move {
            match load_with(session, "serabot-budget", |credentials| {
                fetch_budget(credentials)
            })
            .await {
                Ok(value) => {
                    if let Some(policy) = &value.policy {
                        mode.set(policy.mode);
                        budget_dollars.set(if policy.monthly_budget_cents > 0 {
                            format!("{:.2}", policy.monthly_budget_cents as f64 / 100.0)
                        } else {
                            String::new()
                        });
                        if let Some(route) = &policy.fallback_route {
                            fb_provider.set(route.provider.clone());
                            fb_model.set(route.model.clone());
                        }
                    } else {
                        mode.set(value.mode);
                    }
                    envelope.set(Some(value));
                }
                Err(message) => load_error.set(Some(message)),
            }
        });
    }

    let current = envelope();
    let status = current.as_ref().map(|value| value.status);
    let modes = [
        BudgetMode::AlertOnly,
        BudgetMode::DowngradeRoutines,
        BudgetMode::PauseRoutines,
    ];
    let downgrade = mode() == BudgetMode::DowngradeRoutines;

    rsx! {
        div { class: "card usage-card insights-card",
            div { class: "card-head",
                h3 { class: "card-title", "Budget policy" }
                if let Some(status) = status {
                    StatusChip { tone: status.tone(), text: status.label().to_string() }
                }
            }
            if let Some(message) = load_error() {
                p { class: "tiny", role: "alert", "Budget could not be loaded: {message}" }
            } else if let Some(value) = current {
                if value.budget_cents > 0 {
                    p { class: "tiny",
                        "{format_cents(value.spent_cents)} of {format_cents(value.budget_cents)} this month · {budget_percent(value.spent_cents, value.budget_cents)}%"
                    }
                } else {
                    p { class: "tiny", "No monthly budget set — the breaker is off." }
                }
                div { class: "field",
                    span { class: "field-label", "At 100% of the budget" }
                    div { class: "seg", role: "group", "aria-label": "Budget mode",
                        for item in modes {
                            button {
                                key: "{item.as_str()}",
                                r#type: "button",
                                class: if mode() == item { "seg-btn active" } else { "seg-btn" },
                                "aria-pressed": if mode() == item { "true" } else { "false" },
                                disabled: saving(),
                                onclick: move |_| {
                                    form_error.set(None);
                                    mode.set(item);
                                },
                                "{item.label()}"
                            }
                        }
                    }
                }
                label { class: "field",
                    span { class: "field-label", "Monthly budget (USD; empty disables)" }
                    input {
                        class: "input",
                        r#type: "text",
                        inputmode: "decimal",
                        placeholder: "50.00",
                        value: "{budget_dollars}",
                        disabled: saving(),
                        oninput: move |e| {
                            form_error.set(None);
                            budget_dollars.set(e.value());
                        },
                    }
                }
                if downgrade {
                    label { class: "field",
                        span { class: "field-label", "Fallback route provider" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            maxlength: "120",
                            placeholder: "provider id",
                            value: "{fb_provider}",
                            disabled: saving(),
                            oninput: move |e| {
                                form_error.set(None);
                                fb_provider.set(e.value());
                            },
                        }
                    }
                    label { class: "field",
                        span { class: "field-label", "Fallback route model" }
                        input {
                            class: "input mono",
                            r#type: "text",
                            maxlength: "120",
                            placeholder: "model id",
                            value: "{fb_model}",
                            disabled: saving(),
                            oninput: move |e| {
                                form_error.set(None);
                                fb_model.set(e.value());
                            },
                        }
                    }
                }
                p { class: "tiny",
                    "At 80% you get a warning; at 100% the mode above applies to scheduled routines. Interactive chat always stays available."
                }
                if let Some(message) = form_error() {
                    p { class: "wf-inline-err", role: "alert", "{message}" }
                }
                div { class: "card-head",
                    button {
                        class: "btn primary sm",
                        r#type: "button",
                        disabled: saving(),
                        onclick: move |_| {
                            let dollars_text = budget_dollars.read().trim().to_owned();
                            let cents = if dollars_text.is_empty() {
                                0
                            } else {
                                match dollars_text.parse::<f64>() {
                                    Ok(value) if value.is_finite() && (0.0..=1_000_000.0).contains(&value) => {
                                        (value * 100.0).round() as i64
                                    }
                                    _ => {
                                        form_error.set(Some(
                                            "Enter a monthly budget in dollars (0 or empty disables the breaker).".into(),
                                        ));
                                        return;
                                    }
                                }
                            };
                            let mode_value = *mode.read();
                            let fallback_route = if mode_value == BudgetMode::DowngradeRoutines {
                                let provider = fb_provider.read().trim().to_owned();
                                let model = fb_model.read().trim().to_owned();
                                if provider.is_empty() || model.is_empty() {
                                    form_error.set(Some(
                                        "Downgrade routines needs a fallback provider and model.".into(),
                                    ));
                                    return;
                                }
                                Some(FallbackRouteBody {
                                    provider,
                                    model,
                                    account: None,
                                })
                            } else {
                                None
                            };
                            form_error.set(None);
                            saving.set(true);
                            let input = BudgetPolicyInput {
                                mode: mode_value.as_str(),
                                monthly_budget_cents: cents,
                                fallback_route,
                            };
                            spawn(async move {
                                let result = load_with(session, "serabot-budget-save", move |credentials| {
                                    save_budget(credentials, &input)
                                })
                                .await;
                                saving.set(false);
                                match result {
                                    Ok(value) => envelope.set(Some(value)),
                                    Err(message) => form_error.set(Some(message)),
                                }
                            });
                        },
                        if saving() { "Saving…" } else { "Save policy" }
                    }
                }
            } else {
                p { class: "tiny", role: "status", "Loading budget…" }
            }
        }
    }
}

/// The cost / cache-hit leaderboard per bot and per routine, plus the
/// tool-pack footprint advisor.
#[component]
pub fn RouteRoiCard(session: Signal<Session>, days: u32) -> Element {
    let mut roi = use_signal(|| Option::<RouteRoiReport>::None);
    let mut footprint = use_signal(|| Option::<ToolFootprintReport>::None);
    let mut load_error = use_signal(|| Option::<String>::None);
    let mut loaded_for = use_signal(|| 0u32);

    if loaded_for() != days {
        loaded_for.set(days);
        spawn(async move {
            let window = days.clamp(1, 365);
            let roi_result =
                load_with(session, "serabot-route-roi", move |credentials| {
                    fetch_route_roi(credentials, window)
                })
                .await;
            let footprint_result =
                load_with(session, "serabot-tool-footprint", move |credentials| {
                    fetch_tool_footprint(credentials, window)
                })
                .await;
            match (roi_result, footprint_result) {
                (Ok(report), Ok(packs)) => {
                    load_error.set(None);
                    roi.set(Some(report));
                    footprint.set(Some(packs));
                }
                (Err(message), _) | (_, Err(message)) => load_error.set(Some(message)),
            }
        });
    }

    let entry_row = |entry: insights::RouteRoiEntry| {
        let cache_pct = (entry.cache_hit_ratio * 100.0).round() as i64;
        rsx! {
            tr { key: "{entry.name}",
                td { "{entry.name}" }
                td { class: "num", "{format_cents(entry.cost_cents)}" }
                td { class: "num", title: "{group_digits(entry.total_tokens)} tokens", "{group_digits(entry.total_tokens)}" }
                td { class: "num", "{cache_pct}%" }
                td { class: "num", "{human_latency(entry.latency_p50_ms)}" }
                td { class: "num", "{human_latency(entry.latency_p95_ms)}" }
                td { class: if entry.failover_count > 0 { "num warn-text" } else { "num" }, "{group_digits(entry.failover_count)}" }
            }
        }
    };

    rsx! {
        div { class: "card usage-card insights-card",
            div { class: "card-head",
                h3 { class: "card-title", "Cost & cache-hit leaderboard" }
                span { class: "page-count", "last {days.clamp(1, 365)} days" }
            }
            if let Some(message) = load_error() {
                p { class: "tiny", role: "alert", "Route ROI could not be loaded: {message}" }
            } else if let Some(report) = roi() {
                if report.per_bot.is_empty() && report.per_routine.is_empty() {
                    p { class: "tiny", "No route metrics in this period yet." }
                } else {
                    if !report.per_bot.is_empty() {
                        h4 { class: "card-title", "Per bot" }
                        div { class: "usage-table-wrap",
                            table { class: "usage-table insights-table",
                                thead {
                                    tr {
                                        th { scope: "col", "Bot" }
                                        th { scope: "col", class: "num", "Cost" }
                                        th { scope: "col", class: "num", "Tokens" }
                                        th { scope: "col", class: "num", "Cache hit" }
                                        th { scope: "col", class: "num", "p50" }
                                        th { scope: "col", class: "num", "p95" }
                                        th { scope: "col", class: "num", "Failovers" }
                                    }
                                }
                                tbody {
                                    for entry in report.per_bot.iter().cloned() {
                                        {entry_row(entry)}
                                    }
                                }
                            }
                        }
                    }
                    if !report.per_routine.is_empty() {
                        h4 { class: "card-title", "Per routine" }
                        div { class: "usage-table-wrap",
                            table { class: "usage-table insights-table",
                                thead {
                                    tr {
                                        th { scope: "col", "Routine" }
                                        th { scope: "col", class: "num", "Cost" }
                                        th { scope: "col", class: "num", "Tokens" }
                                        th { scope: "col", class: "num", "Cache hit" }
                                        th { scope: "col", class: "num", "p50" }
                                        th { scope: "col", class: "num", "p95" }
                                        th { scope: "col", class: "num", "Failovers" }
                                    }
                                }
                                tbody {
                                    for entry in report.per_routine.iter().cloned() {
                                        {entry_row(entry)}
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                p { class: "tiny", role: "status", "Loading route ROI…" }
            }
            if let Some(report) = footprint() {
                if !report.bots.is_empty() {
                    h4 { class: "card-title", "Tool-pack footprint" }
                    div { class: "cat-list",
                        for bot in report.bots.iter() {
                            div { key: "{bot.bot}", class: "cat-row",
                                span { class: "cat-label",
                                    "{bot.bot}"
                                    span { class: "tiny", " · packs: {bot.packs.join(\", \")}" }
                                }
                                span { class: "tiny",
                                    "~{group_digits(bot.est_pack_tokens)} tokens/turn · {group_digits(bot.preloaded_tools)} tools"
                                }
                                span { class: "cat-size",
                                    if bot.prunable {
                                        "{bot.unused_tools.len()} unused — strict_tools candidate"
                                    } else if bot.strict_tools {
                                        "strict_tools on"
                                    } else {
                                        "all pack tools used"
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
