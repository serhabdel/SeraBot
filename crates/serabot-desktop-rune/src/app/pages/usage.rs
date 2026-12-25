//! Usage page (0.67, 0.75.4): where turns come from, the cost & cache-hit
//! leaderboard per bot and per routine, and the monthly budget breaker.
//! Mirrors the Dioxus `ui_usage_insights.rs`. Data comes from
//! `GET /v1/usage/insights`, `GET /v1/budget`, `GET /v1/analytics/route-roi`
//! and `GET /v1/analytics/tool-footprint`, each fetched on a worker thread
//! (`remote.rs`) and read here; nothing is awaited on the UI thread.

mod cards;
mod remote;

use std::time::{SystemTime, UNIX_EPOCH};

use rune::{Cx, El, TextEdit, row};
use rune_kit::{Button, ButtonVariant, Kit};

use serabot_desktop::usage_insights::{
    self as insights, BotFootprint, BudgetEnvelope, BudgetMode, BudgetPolicy, BudgetPolicyInput,
    BudgetStatus, ChannelUsage, FallbackRoute, FallbackRouteBody, Insights, RouteRoiEntry,
    RouteRoiReport, ToolFootprintReport, budget_percent, channel_label, fetch_budget,
    fetch_route_roi, fetch_tool_footprint, format_cents, human_latency, save_budget, share_percent,
};

use crate::app::{App, Scene, shell, widgets};
use cards::Tone;
use remote::{OFFLINE, Remote};

/// The windows the page can show, in days. `State::days == 0` means the default.
const DAYS: [u32; 3] = [7, 30, 90];
const DEFAULT_DAYS: u32 = 30;
/// The breaker modes, in switch order.
const MODES: [BudgetMode; 3] = [
    BudgetMode::AlertOnly,
    BudgetMode::DowngradeRoutines,
    BudgetMode::PauseRoutines,
];

#[derive(Default)]
pub struct State {
    /// The selected window; 0 means [`DEFAULT_DAYS`].
    days: u32,
    insights: Remote<Insights>,
    budget: Remote<BudgetEnvelope>,
    roi: Remote<RouteRoiReport>,
    footprint: Remote<ToolFootprintReport>,
    /// The budget form. Filled from the envelope each time it changes.
    mode: usize,
    budget_dollars: TextEdit,
    fb_provider: TextEdit,
    fb_model: TextEdit,
    form_error: Option<String>,
}

impl State {
    fn days(&self) -> u32 {
        if self.days == 0 {
            DEFAULT_DAYS
        } else {
            self.days
        }
    }
}

pub const SCENES: &[Scene] = &[
    ("usage", |app| {
        base(app);
        seed_insights(app);
        seed_budget(app, BudgetMode::AlertOnly, None);
        seed_roi(app);
        seed_footprint(app);
    }),
    ("usage-empty", base),
    ("usage-budget-downgrade", |app| {
        base(app);
        seed_insights(app);
        seed_budget(
            app,
            BudgetMode::DowngradeRoutines,
            Some(FallbackRoute {
                provider: "openai".into(),
                model: "example-mini".into(),
                account: None,
            }),
        );
        seed_roi(app);
        seed_footprint(app);
    }),
];

fn base(app: &mut App) {
    shell::signed_in(app, serabot_desktop::session::Section::Usage);
    app.session.server = "https://serabot.example.invalid".into();
    app.session.state.version = "0.75.5".into();
}

fn seed_insights(app: &mut App) {
    app.ui.usage.insights.seed(Insights {
        days: 30,
        channels: vec![
            ChannelUsage {
                channel: "desktop".into(),
                turns: 120,
                tokens: 45_000,
                last_at: None,
            },
            ChannelUsage {
                channel: "telegram".into(),
                turns: 30,
                tokens: 9_000,
                last_at: None,
            },
        ],
        ..Insights::default()
    });
}

fn seed_budget(app: &mut App, mode: BudgetMode, route: Option<FallbackRoute>) {
    app.ui.usage.budget.seed(BudgetEnvelope {
        status: BudgetStatus::Warning,
        spent_cents: 2_100,
        budget_cents: 2_500,
        percent: 84.0,
        mode,
        policy: Some(BudgetPolicy {
            user_id: "u1".into(),
            mode,
            monthly_budget_cents: 2_500,
            fallback_route: route,
            updated_at: "2026-12-20T09:00:00Z".into(),
        }),
    });
}

fn seed_roi(app: &mut App) {
    app.ui.usage.roi.seed(RouteRoiReport {
        days: 30,
        per_bot: vec![
            RouteRoiEntry {
                name: "main".into(),
                days: 30,
                cache_read_tokens: 8_000,
                cache_write_tokens: 2_000,
                total_tokens: 45_000,
                latency_p50_ms: 900,
                latency_p95_ms: 2_400,
                failover_count: 1,
                cost_cents: 1_234,
                cache_hit_ratio: 0.62,
            },
            RouteRoiEntry {
                name: "scribe".into(),
                total_tokens: 9_000,
                latency_p50_ms: 1_100,
                latency_p95_ms: 2_900,
                cost_cents: 311,
                cache_hit_ratio: 0.91,
                ..RouteRoiEntry::default()
            },
        ],
        per_routine: vec![RouteRoiEntry {
            name: "weekly-digest".into(),
            total_tokens: 12_000,
            latency_p50_ms: 1_200,
            latency_p95_ms: 3_000,
            cost_cents: 240,
            cache_hit_ratio: 0.88,
            ..RouteRoiEntry::default()
        }],
    });
}

fn seed_footprint(app: &mut App) {
    app.ui.usage.footprint.seed(ToolFootprintReport {
        lookback_days: 30,
        bots: vec![BotFootprint {
            bot: "main".into(),
            strict_tools: false,
            packs: vec!["office".into(), "routines".into()],
            preloaded_tools: 42,
            est_pack_tokens: 6_000,
            unused_tools: vec!["pdf_split".into()],
            prunable: true,
        }],
    });
}

// ---------------------------------------------------------------------------
// Loading and saving, each on a worker thread through `Remote`.

fn load_insights(app: &mut App) {
    let days = app.ui.usage.days();
    let credentials = app.session.credentials.clone();
    app.ui
        .usage
        .insights
        .load(&format!("insights-{days}"), move || {
            let credentials = credentials.ok_or_else(|| OFFLINE.to_owned())?;
            insights::fetch(&credentials, days, false)
        });
}

fn load_budget(app: &mut App) {
    let credentials = app.session.credentials.clone();
    app.ui.usage.budget.load("budget", move || {
        let credentials = credentials.ok_or_else(|| OFFLINE.to_owned())?;
        fetch_budget(&credentials)
    });
}

fn load_roi(app: &mut App) {
    let days = app.ui.usage.days();
    let credentials = app.session.credentials.clone();
    app.ui.usage.roi.load(&format!("roi-{days}"), move || {
        let credentials = credentials.ok_or_else(|| OFFLINE.to_owned())?;
        fetch_route_roi(&credentials, days)
    });
    let credentials = app.session.credentials.clone();
    app.ui
        .usage
        .footprint
        .load(&format!("footprint-{days}"), move || {
            let credentials = credentials.ok_or_else(|| OFFLINE.to_owned())?;
            fetch_tool_footprint(&credentials, days)
        });
}

/// Copies the fetched envelope into the form, so the switch and the fields
/// show what is saved. Runs when the envelope's revision changes; between
/// fetches the person's own edits stay untouched.
fn sync_budget_form(app: &mut App) {
    let envelope = app.ui.usage.budget.get().value.clone();
    let Some(envelope) = envelope else {
        return;
    };
    let (mode, cents, route) = match &envelope.policy {
        Some(policy) => (
            policy.mode,
            policy.monthly_budget_cents,
            policy.fallback_route.clone(),
        ),
        None => (envelope.mode, envelope.budget_cents, None),
    };
    let form = &mut app.ui.usage;
    form.mode = MODES.iter().position(|m| *m == mode).unwrap_or(0);
    form.budget_dollars = if cents > 0 {
        TextEdit::new(format!("{:.2}", cents as f64 / 100.0))
    } else {
        TextEdit::default()
    };
    let route = route.unwrap_or_default();
    form.fb_provider = TextEdit::new(route.provider);
    form.fb_model = TextEdit::new(route.model);
    form.form_error = None;
}

/// Validates the form and saves the policy. Validation errors stay local;
/// the request itself runs on a worker thread.
fn save_policy(app: &mut App) {
    let dollars = app.ui.usage.budget_dollars.text.trim().to_owned();
    let cents = if dollars.is_empty() {
        0
    } else {
        match dollars.parse::<f64>() {
            Ok(value) if value.is_finite() && (0.0..=1_000_000.0).contains(&value) => {
                (value * 100.0).round() as i64
            }
            _ => {
                app.ui.usage.form_error = Some(
                    "Enter a monthly budget in dollars (0 or empty disables the breaker).".into(),
                );
                return;
            }
        }
    };
    let mode = MODES[app.ui.usage.mode.min(MODES.len() - 1)];
    let fallback_route = if mode == BudgetMode::DowngradeRoutines {
        let provider = app.ui.usage.fb_provider.text.trim().to_owned();
        let model = app.ui.usage.fb_model.text.trim().to_owned();
        if provider.is_empty() || model.is_empty() {
            app.ui.usage.form_error =
                Some("Downgrade routines needs a fallback provider and model.".into());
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
    app.ui.usage.form_error = None;
    let input = BudgetPolicyInput {
        mode: mode.as_str(),
        monthly_budget_cents: cents,
        fallback_route,
    };
    let credentials = app.session.credentials.clone();
    app.ui.usage.budget.act(
        move || {
            let credentials = credentials.ok_or_else(|| OFFLINE.to_owned())?;
            save_budget(&credentials, &input)
        },
        Some("Policy saved."),
    );
}

// ---------------------------------------------------------------------------
// The cards.

fn tone_for(status: BudgetStatus) -> Tone {
    match status {
        BudgetStatus::Ok => Tone::Ok,
        BudgetStatus::Warning => Tone::Warn,
        BudgetStatus::Critical => Tone::Danger,
    }
}

fn channels_card(app: &App, k: &Kit, days: u32) -> El {
    let slot = app.ui.usage.insights.get();
    let mut body = Vec::new();
    if let Some(error) = &slot.error {
        body.push(cards::error(
            k,
            &format!("Insights could not be loaded: {error}"),
        ));
    } else if let Some(current) = &slot.value {
        let total: i64 = current.channels.iter().map(|row| row.turns).sum();
        if current.channels.is_empty() {
            body.push(cards::small(k, "No turns in this period."));
        } else {
            for row in &current.channels {
                let (label, _) = channel_label(&row.channel);
                body.push(cards::kv(
                    k,
                    label,
                    format!(
                        "{} turns · {}%",
                        cards::group_digits(row.turns),
                        share_percent(row.turns, total)
                    ),
                ));
            }
            body.push(cards::small(
                k,
                format!("{} turns over {days} days.", cards::group_digits(total)),
            ));
        }
    } else {
        body.push(cards::small(k, "Loading insights\u{2026}"));
    }
    cards::card(
        k,
        "Where you talk to your bots",
        &format!("Channels over the last {days} days."),
        vec![],
        body,
    )
}

fn budget_card(app: &App, k: &Kit) -> El {
    let state = &app.ui.usage;
    let slot = state.budget.get();
    let mut aside = Vec::new();
    let mut body = Vec::new();
    if let Some(envelope) = &slot.value {
        aside.push(cards::chip(
            k,
            tone_for(envelope.status),
            envelope.status.label(),
        ));
        if envelope.budget_cents > 0 {
            body.push(cards::small(
                k,
                format!(
                    "{} of {} this month · {}%",
                    format_cents(envelope.spent_cents),
                    format_cents(envelope.budget_cents),
                    budget_percent(envelope.spent_cents, envelope.budget_cents)
                ),
            ));
        } else {
            body.push(cards::small(
                k,
                "No monthly budget set — the breaker is off.",
            ));
        }
    }
    if let Some(error) = &slot.error {
        body.push(cards::error(
            k,
            &format!("Budget could not be loaded: {error}"),
        ));
    }
    if slot.value.is_some() {
        body.push(cards::choices(
            k,
            "usage-budget-mode",
            "At 100% of the budget",
            &["Alert only", "Downgrade routines", "Pause routines"],
            Some(state.mode),
            |s: &mut App, index, _| {
                s.ui.usage.mode = index.min(MODES.len() - 1);
                s.ui.usage.form_error = None;
            },
        ));
        body.push(cards::field(
            k,
            "Monthly budget (USD; empty disables)",
            &state.budget_dollars,
            "50.00",
            |s: &mut App| &mut s.ui.usage.budget_dollars,
        ));
        if MODES[state.mode.min(MODES.len() - 1)] == BudgetMode::DowngradeRoutines {
            body.push(cards::field(
                k,
                "Fallback route provider",
                &state.fb_provider,
                "provider id",
                |s: &mut App| &mut s.ui.usage.fb_provider,
            ));
            body.push(cards::field(
                k,
                "Fallback route model",
                &state.fb_model,
                "model id",
                |s: &mut App| &mut s.ui.usage.fb_model,
            ));
        }
        body.push(cards::small(
            k,
            "At 80% you get a warning; at 100% the mode above applies to scheduled routines. Interactive chat always stays available.",
        ));
        if let Some(message) = &state.form_error {
            body.push(cards::error(k, message));
        }
        if let Some(notice) = &slot.notice {
            body.push(cards::small(k, notice.clone()));
        }
        let saving = slot.busy;
        body.push(
            row().w_full().justify_end().child(
                Button::new(if saving {
                    "Saving\u{2026}"
                } else {
                    "Save policy"
                })
                .variant(ButtonVariant::Submit)
                .disabled(saving)
                .on_press(save_policy)
                .build(k)
                .key("usage-budget-save"),
            ),
        );
    } else if slot.error.is_none() {
        body.push(cards::small(k, "Loading budget\u{2026}"));
    }
    cards::card(
        k,
        "Budget policy",
        "What happens when the month's spend reaches the budget.",
        aside,
        body,
    )
}

/// One leaderboard table: a header row, then one row per entry.
fn leaderboard(k: &Kit, first: &str, entries: &[RouteRoiEntry]) -> El {
    let widths = [190.0, 78.0, 88.0, 78.0, 70.0, 70.0, 82.0];
    let head = ["", "Cost", "Tokens", "Cache hit", "p50", "p95", "Failovers"];
    let mut table = rune::col().w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                rune::text(first.to_owned())
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .w(widths[0]),
            )
            .children(
                head.iter()
                    .skip(1)
                    .zip(widths.iter().skip(1))
                    .map(|(label, width)| {
                        rune::text((*label).to_owned())
                            .font(k.ty.small_medium)
                            .color(k.c.text_faint)
                            .w(*width)
                    }),
            ),
    );
    for entry in entries {
        let cache_pct = (entry.cache_hit_ratio * 100.0).round() as i64;
        let failovers = cards::group_digits(entry.failover_count);
        table = table.child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(
                    rune::text(entry.name.clone())
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .w(widths[0])
                        .wrap(),
                )
                .child(cell(k, format_cents(entry.cost_cents), widths[1], false))
                .child(cell(
                    k,
                    cards::group_digits(entry.total_tokens),
                    widths[2],
                    false,
                ))
                .child(cell(k, format!("{cache_pct}%"), widths[3], false))
                .child(cell(
                    k,
                    human_latency(entry.latency_p50_ms),
                    widths[4],
                    false,
                ))
                .child(cell(
                    k,
                    human_latency(entry.latency_p95_ms),
                    widths[5],
                    false,
                ))
                .child(cell(k, failovers, widths[6], entry.failover_count > 0)),
        );
    }
    table
}

fn cell(k: &Kit, value: String, width: f32, warn: bool) -> El {
    rune::text(value)
        .font(k.ty.ui)
        .color(if warn { k.c.warning.fg } else { k.c.text_base })
        .w(width)
}

fn roi_card(app: &App, k: &Kit, days: u32) -> El {
    let state = &app.ui.usage;
    let slot = state.roi.get();
    let mut body = Vec::new();
    if let Some(error) = &slot.error {
        body.push(cards::error(
            k,
            &format!("Route ROI could not be loaded: {error}"),
        ));
    } else if let Some(report) = &slot.value {
        if report.per_bot.is_empty() && report.per_routine.is_empty() {
            body.push(cards::small(k, "No route metrics in this period yet."));
        } else {
            if !report.per_bot.is_empty() {
                body.push(cards::strong(k, "Per bot"));
                body.push(leaderboard(k, "Bot", &report.per_bot));
            }
            if !report.per_routine.is_empty() {
                body.push(cards::strong(k, "Per routine"));
                body.push(leaderboard(k, "Routine", &report.per_routine));
            }
        }
    } else {
        body.push(cards::small(k, "Loading route ROI\u{2026}"));
    }
    let footprint = state.footprint.get();
    if let Some(error) = &footprint.error {
        body.push(cards::error(
            k,
            &format!("Tool footprint could not be loaded: {error}"),
        ));
    } else if let Some(report) = &footprint.value
        && !report.bots.is_empty()
    {
        body.push(cards::strong(k, "Tool-pack footprint"));
        for bot in &report.bots {
            let note = if bot.prunable {
                format!("{} unused — strict_tools candidate", bot.unused_tools.len())
            } else if bot.strict_tools {
                "strict_tools on".to_owned()
            } else {
                "all pack tools used".to_owned()
            };
            body.push(
                row()
                    .w_full()
                    .gap(12.0)
                    .items_start()
                    .child(
                        rune::text(bot.bot.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .w(140.0)
                            .wrap(),
                    )
                    .child(
                        cards::small(
                            k,
                            format!(
                                "packs: {} · ~{} tokens/turn · {} tools",
                                bot.packs.join(", "),
                                cards::group_digits(bot.est_pack_tokens),
                                cards::group_digits(bot.preloaded_tools)
                            ),
                        )
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(cards::small(k, note)),
            );
        }
    }
    cards::card(
        k,
        "Cost & cache-hit leaderboard",
        &format!("Last {days} days, per bot and per routine."),
        vec![],
        body,
    )
}

pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    let state = &app.ui.usage;
    let days = state.days();
    // Keep frames coming while a fetch is in flight, so its answer shows up.
    if state.insights.busy() || state.budget.busy() || state.roi.busy() || state.footprint.busy() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        cx.wake_at_unix(now + 150);
    }

    let mut blocks = vec![
        cards::once(format!("usage-load-insights-{days}"), |s: &mut App, _| {
            load_insights(s)
        }),
        cards::once("usage-load-budget".to_owned(), |s: &mut App, _| {
            load_budget(s)
        }),
        cards::once(format!("usage-load-roi-{days}"), |s: &mut App, _| {
            load_roi(s)
        }),
    ];
    // The form follows the envelope: a new revision remounts this and copies
    // the saved policy into the switch and the fields.
    let revision = state.budget.get().revision;
    blocks.push(cards::once(
        format!("usage-budget-form-{revision}"),
        |s: &mut App, _| sync_budget_form(s),
    ));
    blocks.push(channels_card(app, k, days));
    blocks.push(budget_card(app, k));
    blocks.push(roi_card(app, k, days));

    let period = cards::choices(
        k,
        "usage-days",
        "Period",
        &["7 days", "30 days", "90 days"],
        Some(DAYS.iter().position(|d| *d == days).unwrap_or(1)),
        |s: &mut App, index, _| {
            s.ui.usage.days = DAYS[index.min(DAYS.len() - 1)];
        },
    );
    widgets::page_with(
        k,
        "Usage",
        "Where your turns come from, what each route cost, and the monthly budget breaker.",
        Some(period),
        blocks,
    )
}

#[cfg(test)]
mod tests;
