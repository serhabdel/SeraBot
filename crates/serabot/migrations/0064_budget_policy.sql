-- Budget circuit breakers & route ROI (0.75.4, pillar 4).
--
-- budget_policies: one row per member. mode is alert_only (default),
-- downgrade_routines or pause_routines; monthly_budget_cents = 0 disables
-- the breaker. fallback_route_json names the cheaper route scheduled
-- routines switch to at 100% under downgrade_routines.
--
-- route_roi_metrics: one daily aggregate row per (user, bot, routine).
-- latency_p50_ms / latency_p95_ms are recomputed on every recorded sample
-- from latency_samples_json (bounded per day); tokens, failovers and cost
-- accumulate. cache_write_tokens stays 0 while the wire Usage folds cache
-- creation into prompt tokens (Anthropic) — the column is kept so a wire
-- that reports cache writes separately can fill it without a migration.

CREATE TABLE IF NOT EXISTS budget_policies (
    user_id TEXT PRIMARY KEY,
    mode TEXT NOT NULL DEFAULT 'alert_only',
    monthly_budget_cents INTEGER NOT NULL DEFAULT 0,
    fallback_route_json TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS route_roi_metrics (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    bot_name TEXT NOT NULL DEFAULT '',
    routine_name TEXT NOT NULL DEFAULT '',
    date TEXT NOT NULL,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    total_tokens INTEGER NOT NULL DEFAULT 0,
    latency_p50_ms INTEGER NOT NULL DEFAULT 0,
    latency_p95_ms INTEGER NOT NULL DEFAULT 0,
    failover_count INTEGER NOT NULL DEFAULT 0,
    cost_cents INTEGER NOT NULL DEFAULT 0,
    latency_samples_json TEXT NOT NULL DEFAULT '[]',
    UNIQUE(user_id, bot_name, routine_name, date)
);
CREATE INDEX IF NOT EXISTS idx_route_roi_metrics_user_date
    ON route_roi_metrics(user_id, date DESC);
CREATE INDEX IF NOT EXISTS idx_route_roi_metrics_user_bot
    ON route_roi_metrics(user_id, bot_name, date DESC);
CREATE INDEX IF NOT EXISTS idx_route_roi_metrics_user_routine
    ON route_roi_metrics(user_id, routine_name, date DESC);
