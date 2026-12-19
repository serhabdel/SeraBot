// Usage insights (0.67): parsing and view rules for GET /v1/usage/insights.
// Mirrors crates/serabot-desktop/src/usage_insights.rs. Counts and sizes only,
// never message text. Every field is optional on the wire: a missing or
// wrong-typed value falls back to its default, so the screen never breaks on
// an older or newer server.

const _maxRows = 200;
const _maxText = 200;

/// A whole number from any JSON number or numeric string; 0 otherwise.
int insightInt(Object? v) {
  if (v is int) {
    return v;
  }
  if (v is num && v.isFinite) {
    return v.toInt();
  }
  if (v is String) {
    return int.tryParse(v.trim()) ?? 0;
  }
  return 0;
}

/// A decimal from any finite JSON number; 0 otherwise.
double insightDouble(Object? v) {
  if (v is num && v.isFinite) {
    return v.toDouble();
  }
  return 0;
}

/// Display text: control characters removed, at most [max] code points.
String insightText(Object? v, [int max = _maxText]) {
  if (v is! String) {
    return '';
  }
  final kept = v.runes
      .where((r) => r > 0x1f && !(r >= 0x7f && r <= 0x9f))
      .take(max);
  return String.fromCharCodes(kept).trim();
}

/// Same as [insightText] but null when empty.
String? insightOptText(Object? v, [int max = _maxText]) {
  final text = insightText(v, max);
  return text.isEmpty ? null : text;
}

/// Object rows of a JSON list, bounded. Anything else is an empty list.
List<Map<String, dynamic>> insightRows(Object? v) {
  if (v is! List) {
    return const [];
  }
  return v.whereType<Map<String, dynamic>>().take(_maxRows).toList();
}

Map<String, dynamic> _asMap(Object? v) =>
    v is Map<String, dynamic> ? v : const <String, dynamic>{};

class InsightChannel {
  const InsightChannel({
    required this.channel,
    this.turns = 0,
    this.tokens = 0,
    this.lastAt,
  });

  factory InsightChannel.fromJson(Map<String, dynamic> json) {
    return InsightChannel(
      channel: insightText(json['channel'], 32),
      turns: insightInt(json['turns']),
      tokens: insightInt(json['tokens']),
      lastAt: insightOptText(json['last_at'], 64),
    );
  }

  final String channel;
  final int turns;
  final int tokens;
  final String? lastAt;
}

class InsightTunnelDay {
  const InsightTunnelDay({
    required this.day,
    this.tunnels = 0,
    this.bytesToProvider = 0,
    this.bytesFromProvider = 0,
  });

  factory InsightTunnelDay.fromJson(Map<String, dynamic> json) {
    return InsightTunnelDay(
      day: insightText(json['day'], 16),
      tunnels: insightInt(json['tunnels']),
      bytesToProvider: insightInt(json['bytes_to_provider']),
      bytesFromProvider: insightInt(json['bytes_from_provider']),
    );
  }

  final String day;
  final int tunnels;
  final int bytesToProvider;
  final int bytesFromProvider;

  int get bytes => bytesToProvider + bytesFromProvider;
}

class InsightTunnelHost {
  const InsightTunnelHost({
    required this.host,
    this.tunnels = 0,
    this.bytes = 0,
    this.avgSeconds = 0,
  });

  factory InsightTunnelHost.fromJson(Map<String, dynamic> json) {
    return InsightTunnelHost(
      host: insightText(json['host'], 253),
      tunnels: insightInt(json['tunnels']),
      bytes: insightInt(json['bytes']),
      avgSeconds: insightInt(json['avg_seconds']),
    );
  }

  final String host;
  final int tunnels;
  final int bytes;
  final int avgSeconds;
}

class InsightTunnel {
  const InsightTunnel({
    this.tunnels = 0,
    this.bytesToProvider = 0,
    this.bytesFromProvider = 0,
    this.perDay = const [],
    this.perHost = const [],
    this.relayedCalls = 0,
    this.totalCalls = 0,
  });

  factory InsightTunnel.fromJson(Object? value) {
    final json = _asMap(value);
    return InsightTunnel(
      tunnels: insightInt(json['tunnels']),
      bytesToProvider: insightInt(json['bytes_to_provider']),
      bytesFromProvider: insightInt(json['bytes_from_provider']),
      perDay: [
        for (final row in insightRows(json['per_day']))
          InsightTunnelDay.fromJson(row),
      ],
      perHost: [
        for (final row in insightRows(json['per_host']))
          InsightTunnelHost.fromJson(row),
      ],
      relayedCalls: insightInt(json['relayed_calls']),
      totalCalls: insightInt(json['total_calls']),
    );
  }

  final int tunnels;
  final int bytesToProvider;
  final int bytesFromProvider;
  final List<InsightTunnelDay> perDay;
  final List<InsightTunnelHost> perHost;
  final int relayedCalls;
  final int totalCalls;

  int get bytes => bytesToProvider + bytesFromProvider;

  /// Share of model calls that went through the PC, 0 to 100.
  int get relayedPercent => sharePercent(relayedCalls, totalCalls);
}

class InsightModel {
  const InsightModel({
    required this.provider,
    required this.model,
    this.calls = 0,
    this.avgLatencyMs = 0,
    this.p95LatencyMs = 0,
    this.relayedCalls = 0,
    this.failovers = 0,
  });

  factory InsightModel.fromJson(Map<String, dynamic> json) {
    return InsightModel(
      provider: insightText(json['provider'], 64),
      model: insightText(json['model'], 128),
      calls: insightInt(json['calls']),
      avgLatencyMs: insightInt(json['avg_latency_ms']),
      p95LatencyMs: insightInt(json['p95_latency_ms']),
      relayedCalls: insightInt(json['relayed_calls']),
      failovers: insightInt(json['failovers']),
    );
  }

  final String provider;
  final String model;
  final int calls;
  final int avgLatencyMs;
  final int p95LatencyMs;
  final int relayedCalls;
  final int failovers;

  /// Share of this model's calls sent through the PC, 0 to 100.
  int get relayedPercent => sharePercent(relayedCalls, calls);
}

/// One server load sample (admin only). Percentages are 0 to 100.
class InsightResourceSample {
  const InsightResourceSample({
    this.at = '',
    this.cpuPercent = 0,
    this.memoryPercent = 0,
    this.processRssBytes = 0,
  });

  factory InsightResourceSample.fromJson(Map<String, dynamic> json) {
    return InsightResourceSample(
      at: insightText(json['at'], 64),
      cpuPercent: insightDouble(json['cpu_percent'])
          .clamp(0.0, 100.0)
          .toDouble(),
      memoryPercent: insightDouble(json['memory_percent'])
          .clamp(0.0, 100.0)
          .toDouble(),
      processRssBytes: insightInt(json['process_rss_bytes']),
    );
  }

  final String at;
  final double cpuPercent;
  final double memoryPercent;
  final int processRssBytes;
}

class UsageInsights {
  const UsageInsights({
    this.days = 7,
    this.scope = 'me',
    this.channels = const [],
    this.tunnel = const InsightTunnel(),
    this.relayOnline = false,
    this.models = const [],
    this.resources,
  });

  factory UsageInsights.fromJson(Map<String, dynamic> json) {
    final resources = json['resources'];
    final days = insightInt(json['days']);
    return UsageInsights(
      days: days <= 0 ? 7 : days,
      scope: insightText(json['scope'], 16),
      channels: [
        for (final row in insightRows(json['channels']))
          InsightChannel.fromJson(row),
      ],
      tunnel: InsightTunnel.fromJson(json['tunnel']),
      relayOnline: json['relay_online'] == true,
      models: [
        for (final row in insightRows(json['models']))
          InsightModel.fromJson(row),
      ],
      // Admin only: a list when the server sent one, null for members.
      resources: resources is List
          ? [
              for (final row in insightRows(resources))
                InsightResourceSample.fromJson(row),
            ]
          : null,
    );
  }

  final int days;
  final String scope;
  final List<InsightChannel> channels;
  final InsightTunnel tunnel;
  final bool relayOnline;
  final List<InsightModel> models;
  final List<InsightResourceSample>? resources;

  /// Replies started in this period, across every channel.
  int get replies => channels.fold(0, (sum, c) => sum + c.turns);

  /// Tokens used in this period, across every channel.
  int get tokens => channels.fold(0, (sum, c) => sum + c.tokens);
}

/// Whole-number share of [part] in [total], 0 when there is no total.
int sharePercent(int part, int total) {
  if (total <= 0 || part <= 0) {
    return 0;
  }
  final rounded = (part * 100 / total).round();
  return rounded > 100 ? 100 : rounded;
}

/// What a channel is called on the card.
String channelLabel(String channel) {
  return switch (channel) {
    'desktop' => 'This PC app',
    'mobile' => 'Phone app',
    'telegram' => 'Telegram',
    'whatsapp' => 'WhatsApp',
    'app' => 'App (before 0.67)',
    'api' => 'API and scripts',
    _ => 'Schedules and watches',
  };
}

/// "850 B", "2 KB", "3.0 MB", "1.2 GB".
String humanBytes(int bytes) {
  final value = bytes < 0 ? 0.0 : bytes.toDouble();
  const kb = 1024.0;
  if (value >= kb * kb * kb) {
    return '${(value / (kb * kb * kb)).toStringAsFixed(1)} GB';
  }
  if (value >= kb * kb) {
    return '${(value / (kb * kb)).toStringAsFixed(1)} MB';
  }
  if (value >= kb) {
    return '${(value / kb).toStringAsFixed(0)} KB';
  }
  return '${value.toStringAsFixed(0)} B';
}

/// "850 ms", "2.4 s", or a dash when there is no sample.
String humanLatency(int ms) {
  if (ms <= 0) {
    return '—';
  }
  if (ms < 1000) {
    return '$ms ms';
  }
  return '${(ms / 1000).toStringAsFixed(1)} s';
}

/// "1,234,567".
String formatCount(int value) {
  final digits = value.abs().toString();
  final buffer = StringBuffer(value < 0 ? '-' : '');
  for (var i = 0; i < digits.length; i++) {
    if (i > 0 && (digits.length - i) % 3 == 0) {
      buffer.write(',');
    }
    buffer.write(digits[i]);
  }
  return buffer.toString();
}

// ---------------------------------------------------------------------------
// Budget circuit breakers & route ROI (0.75.4, pillar 4)
// Mirrors crates/serabot-desktop/src/usage_insights.rs. Every field is
// optional on the wire and falls back to its default.
// ---------------------------------------------------------------------------

/// The budget modes the server accepts, in switch order.
const budgetModes = ['alert_only', 'downgrade_routines', 'pause_routines'];

/// The label shown on the policy switch.
String budgetModeLabel(String mode) {
  return switch (mode) {
    'alert_only' => 'Alert only',
    'downgrade_routines' => 'Downgrade routines',
    'pause_routines' => 'Pause routines',
    _ => mode,
  };
}

/// The status banner text.
String budgetStatusLabel(String status) {
  return switch (status) {
    'ok' => 'Within budget',
    'warning' => 'Near budget (80%)',
    'critical' => 'Budget reached (100%)',
    _ => status,
  };
}

/// "$12.34"; negative amounts keep their sign.
String formatCents(int cents) {
  final sign = cents < 0 ? '-' : '';
  final abs = cents.abs();
  return '$sign\$${abs ~/ 100}.${(abs % 100).toString().padLeft(2, '0')}';
}

/// Whole-number percent of budget spent, 0 when there is no budget.
int budgetPercent(int spentCents, int budgetCents) {
  if (budgetCents <= 0 || spentCents <= 0) {
    return 0;
  }
  final rounded = (spentCents * 100 / budgetCents).round();
  return rounded > 999 ? 999 : rounded;
}

/// The cheaper route scheduled routines switch to under `downgrade_routines`.
class BudgetFallbackRoute {
  const BudgetFallbackRoute({
    required this.provider,
    required this.model,
    this.account,
  });

  factory BudgetFallbackRoute.fromJson(Object? value) {
    final json = _asMap(value);
    return BudgetFallbackRoute(
      provider: insightText(json['provider'], 120),
      model: insightText(json['model'], 120),
      account: insightOptText(json['account'], 120),
    );
  }

  final String provider;
  final String model;
  final String? account;

  Map<String, dynamic> toJson() => {
    'provider': provider,
    'model': model,
    if (account != null) 'account': account,
  };
}

/// The member's saved budget policy.
class BudgetPolicy {
  const BudgetPolicy({
    this.mode = 'alert_only',
    this.monthlyBudgetCents = 0,
    this.fallbackRoute,
    this.updatedAt = '',
  });

  factory BudgetPolicy.fromJson(Object? value) {
    final json = _asMap(value);
    return BudgetPolicy(
      mode: insightText(json['mode'], 32),
      monthlyBudgetCents: insightInt(json['monthly_budget_cents']),
      fallbackRoute: json['fallback_route'] == null
          ? null
          : BudgetFallbackRoute.fromJson(json['fallback_route']),
      updatedAt: insightText(json['updated_at'], 64),
    );
  }

  final String mode;
  final int monthlyBudgetCents;
  final BudgetFallbackRoute? fallbackRoute;
  final String updatedAt;
}

/// `GET /v1/budget` (and the `PUT /v1/budget` response).
class BudgetView {
  const BudgetView({
    this.status = 'ok',
    this.spentCents = 0,
    this.budgetCents = 0,
    this.percent = 0,
    this.mode = 'alert_only',
    this.policy,
  });

  factory BudgetView.fromJson(Map<String, dynamic> json) {
    // Missing or wrong-typed status/mode fall back to the safe defaults,
    // like the desktop serde defaults do.
    final status = insightText(json['status'], 16);
    final mode = insightText(json['mode'], 32);
    return BudgetView(
      status: status.isEmpty ? 'ok' : status,
      spentCents: insightInt(json['spent_cents']),
      budgetCents: insightInt(json['budget_cents']),
      percent: insightDouble(json['percent']),
      mode: budgetModes.contains(mode) ? mode : 'alert_only',
      policy: json['policy'] == null
          ? null
          : BudgetPolicy.fromJson(json['policy']),
    );
  }

  final String status;
  final int spentCents;
  final int budgetCents;
  final double percent;
  final String mode;
  final BudgetPolicy? policy;
}

/// The body `PUT /v1/budget` accepts.
class BudgetUpdate {
  const BudgetUpdate({
    required this.mode,
    required this.monthlyBudgetCents,
    this.fallbackRoute,
  });

  final String mode;
  final int monthlyBudgetCents;
  final BudgetFallbackRoute? fallbackRoute;

  Map<String, dynamic> toJson() => {
    'mode': mode,
    'monthly_budget_cents': monthlyBudgetCents,
    'fallback_route': fallbackRoute?.toJson(),
  };
}

/// One leaderboard row: a bot or a routine over the report period.
class RouteRoiEntry {
  const RouteRoiEntry({
    required this.name,
    this.days = 0,
    this.cacheReadTokens = 0,
    this.cacheWriteTokens = 0,
    this.totalTokens = 0,
    this.latencyP50Ms = 0,
    this.latencyP95Ms = 0,
    this.failoverCount = 0,
    this.costCents = 0,
    this.cacheHitRatio = 0,
  });

  factory RouteRoiEntry.fromJson(Map<String, dynamic> json) {
    return RouteRoiEntry(
      name: insightText(json['name'], 128),
      days: insightInt(json['days']),
      cacheReadTokens: insightInt(json['cache_read_tokens']),
      cacheWriteTokens: insightInt(json['cache_write_tokens']),
      totalTokens: insightInt(json['total_tokens']),
      latencyP50Ms: insightInt(json['latency_p50_ms']),
      latencyP95Ms: insightInt(json['latency_p95_ms']),
      failoverCount: insightInt(json['failover_count']),
      costCents: insightInt(json['cost_cents']),
      cacheHitRatio: insightDouble(
        json['cache_hit_ratio'],
      ).clamp(0.0, 1.0).toDouble(),
    );
  }

  final String name;
  final int days;
  final int cacheReadTokens;
  final int cacheWriteTokens;
  final int totalTokens;
  final int latencyP50Ms;
  final int latencyP95Ms;
  final int failoverCount;
  final int costCents;
  final double cacheHitRatio;

  /// Cache-read share as a whole percent, 0 to 100.
  int get cacheHitPercent {
    final percent = (cacheHitRatio * 100).round();
    if (percent < 0) {
      return 0;
    }
    return percent > 100 ? 100 : percent;
  }
}

/// `GET /v1/analytics/route-roi`.
class RouteRoiReport {
  const RouteRoiReport({
    this.days = 30,
    this.perBot = const [],
    this.perRoutine = const [],
  });

  factory RouteRoiReport.fromJson(Map<String, dynamic> json) {
    return RouteRoiReport(
      days: insightInt(json['days']),
      perBot: [
        for (final row in insightRows(json['per_bot'])) RouteRoiEntry.fromJson(row),
      ],
      perRoutine: [
        for (final row in insightRows(json['per_routine']))
          RouteRoiEntry.fromJson(row),
      ],
    );
  }

  final int days;
  final List<RouteRoiEntry> perBot;
  final List<RouteRoiEntry> perRoutine;

  bool get isEmpty => perBot.isEmpty && perRoutine.isEmpty;
}

/// One bot's preloaded tool-pack footprint.
class BotFootprint {
  const BotFootprint({
    required this.bot,
    this.strictTools = false,
    this.packs = const [],
    this.preloadedTools = 0,
    this.estPackTokens = 0,
    this.unusedTools = const [],
    this.prunable = false,
  });

  factory BotFootprint.fromJson(Map<String, dynamic> json) {
    final rawPacks = json['packs'];
    final rawUnused = json['unused_tools'];
    return BotFootprint(
      bot: insightText(json['bot'], 128),
      strictTools: json['strict_tools'] == true,
      packs: rawPacks is List
          ? [for (final p in rawPacks) insightText(p, 64)].where((p) => p.isNotEmpty).toList()
          : const [],
      preloadedTools: insightInt(json['preloaded_tools']),
      estPackTokens: insightInt(json['est_pack_tokens']),
      unusedTools: rawUnused is List
          ? [for (final t in rawUnused) insightText(t, 128)].where((t) => t.isNotEmpty).toList()
          : const [],
      prunable: json['prunable'] == true,
    );
  }

  final String bot;
  final bool strictTools;
  final List<String> packs;
  final int preloadedTools;
  final int estPackTokens;
  final List<String> unusedTools;
  final bool prunable;
}

/// `GET /v1/analytics/tool-footprint`.
class ToolFootprintReport {
  const ToolFootprintReport({this.lookbackDays = 30, this.bots = const []});

  factory ToolFootprintReport.fromJson(Map<String, dynamic> json) {
    return ToolFootprintReport(
      lookbackDays: insightInt(json['lookback_days']),
      bots: [
        for (final row in insightRows(json['bots'])) BotFootprint.fromJson(row),
      ],
    );
  }

  final int lookbackDays;
  final List<BotFootprint> bots;
}

/// One synthetic check in a route canary report.
class CanaryCheck {
  const CanaryCheck({
    required this.name,
    this.passed = false,
    this.skipped = false,
    this.detail = '',
  });

  factory CanaryCheck.fromJson(Map<String, dynamic> json) {
    return CanaryCheck(
      name: insightText(json['name'], 64),
      passed: json['passed'] == true,
      skipped: json['skipped'] == true,
      detail: insightText(json['detail'], 300),
    );
  }

  final String name;
  final bool passed;
  final bool skipped;
  final String detail;

  String get verdict => skipped
      ? 'skipped'
      : passed
      ? 'passed'
      : 'FAILED';
}

/// `POST /v1/providers/{id}/canary`.
class CanaryReport {
  const CanaryReport({
    this.provider = '',
    this.model = '',
    this.passed = false,
    this.checks = const [],
  });

  factory CanaryReport.fromJson(Map<String, dynamic> json) {
    return CanaryReport(
      provider: insightText(json['provider'], 120),
      model: insightText(json['model'], 120),
      passed: json['passed'] == true,
      checks: [
        for (final row in insightRows(json['checks'])) CanaryCheck.fromJson(row),
      ],
    );
  }

  final String provider;
  final String model;
  final bool passed;
  final List<CanaryCheck> checks;
}
