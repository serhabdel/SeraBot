import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../chat_models.dart';
import '../usage_insights_models.dart';
import '../widgets.dart';
import 'health_cards.dart';

/// Usage insights (`GET /v1/usage/insights` and `GET /v1/usage`, 0.67): where
/// the member talks to their bots, the PC tunnel, model speed and reliability,
/// and, for the admin, server load. Mirrors the desktop Usage tab. Counts only.
class UsageInsightsScreen extends StatefulWidget {
  const UsageInsightsScreen({super.key, required this.app});

  final AppState app;

  @override
  State<UsageInsightsScreen> createState() => _UsageInsightsScreenState();
}

class _UsageInsightsScreenState extends State<UsageInsightsScreen> {
  int _days = 7;
  bool _loading = true;
  String? _error;
  UsageInsights? _insights;
  UsageReport? _report;

  // Budget circuit breaker & route ROI (0.75.4).
  BudgetView? _budget;
  RouteRoiReport? _roi;
  ToolFootprintReport? _footprint;
  String _budgetMode = 'alert_only';
  final _budgetDollars = TextEditingController();
  final _fbProvider = TextEditingController();
  final _fbModel = TextEditingController();
  bool _savingBudget = false;
  String? _budgetFormError;
  bool _budgetFormDirty = false;

  /// Guards against an older response landing after a newer one.
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _budgetDollars.dispose();
    _fbProvider.dispose();
    _fbModel.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final generation = ++_generation;
    final days = _days;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final client = widget.app.client;
      final insights = await client.usageInsights(days: days);
      final report = await client.usage(days: days);
      // The pillar-4 endpoints are optional: an older server answers 404 and
      // the rest of the screen must keep working.
      final roiDays = days < 30 ? 30 : days;
      final budget = await _optional(() => client.budget());
      final roi = await _optional(() => client.routeRoi(days: roiDays));
      final footprint = await _optional(
        () => client.toolFootprint(days: roiDays),
      );
      if (!mounted || generation != _generation) {
        return;
      }
      setState(() {
        _insights = insights;
        _report = report;
        _budget = budget;
        _roi = roi;
        _footprint = footprint;
        _loading = false;
      });
      if (budget != null) {
        _hydrateBudgetForm(budget);
      }
    } on ApiException catch (e) {
      if (!mounted || generation != _generation) {
        return;
      }
      setState(() {
        _error = e.messageForUser();
        _loading = false;
      });
    }
  }

  /// Fill the policy form from the server view. Only runs while the form is
  /// pristine so a refresh never eats an edit in progress.
  void _hydrateBudgetForm(BudgetView budget) {
    if (_budgetFormDirty || _budgetFormError != null || _savingBudget) {
      return;
    }
    final policy = budget.policy;
    final mode = policy?.mode ?? budget.mode;
    final cents = policy?.monthlyBudgetCents ?? budget.budgetCents;
    final route = policy?.fallbackRoute;
    setState(() {
      _budgetMode = budgetModes.contains(mode) ? mode : 'alert_only';
      _budgetDollars.text = _dollarsText(cents);
      _fbProvider.text = route?.provider ?? '';
      _fbModel.text = route?.model ?? '';
      _budgetFormError = null;
    });
  }

  static String _dollarsText(int cents) {
    if (cents <= 0) {
      return '';
    }
    return (cents / 100).toStringAsFixed(2);
  }

  Future<void> _saveBudget() async {
    final dollarsText = _budgetDollars.text.trim();
    final int cents;
    if (dollarsText.isEmpty) {
      cents = 0;
    } else {
      final dollars = double.tryParse(dollarsText);
      if (dollars == null || !dollars.isFinite || dollars < 0 || dollars > 1000000) {
        setState(() {
          _budgetFormError =
              'Enter a monthly budget in dollars (0 or empty disables the breaker).';
        });
        return;
      }
      cents = (dollars * 100).round();
    }
    BudgetFallbackRoute? fallback;
    if (_budgetMode == 'downgrade_routines') {
      final provider = _fbProvider.text.trim();
      final model = _fbModel.text.trim();
      if (provider.isEmpty || model.isEmpty) {
        setState(() {
          _budgetFormError =
              'Downgrade routines needs a fallback provider and model.';
        });
        return;
      }
      fallback = BudgetFallbackRoute(provider: provider, model: model);
    }
    setState(() {
      _savingBudget = true;
      _budgetFormError = null;
    });
    try {
      final updated = await widget.app.client.saveBudget(
        BudgetUpdate(
          mode: _budgetMode,
          monthlyBudgetCents: cents,
          fallbackRoute: fallback,
        ),
      );
      if (!mounted) {
        return;
      }
      setState(() {
        _budget = updated;
        _savingBudget = false;
        _budgetFormDirty = false;
      });
      _hydrateBudgetForm(updated);
    } on ApiException catch (e) {
      if (!mounted) {
        return;
      }
      setState(() {
        _savingBudget = false;
        _budgetFormError = e.messageForUser();
      });
    }
  }

  void _setDays(int days) {
    if (days == _days) {
      return;
    }
    setState(() => _days = days);
    _load();
  }

  /// Runs one optional endpoint call; an older server's 404 (or any API
  /// error) degrades to null instead of breaking the screen.
  Future<T?> _optional<T>(Future<T> Function() call) async {
    try {
      return await call();
    } on ApiException {
      return null;
    }
  }

  @override
  Widget build(BuildContext context) {
    final insights = _insights;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Usage insights'),
        actions: [
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: ListView(
          padding: const EdgeInsets.all(16),
          children: [
            Center(
              child: SegmentedButton<int>(
                key: const Key('usage-days'),
                segments: const [
                  ButtonSegment(value: 7, label: Text('7 days')),
                  ButtonSegment(value: 30, label: Text('30 days')),
                ],
                selected: {_days},
                onSelectionChanged: _loading ? null : (s) => _setDays(s.first),
              ),
            ),
            const SizedBox(height: 12),
            if (_error != null) ...[
              ErrorBanner(_error!, onRetry: _load),
              const SizedBox(height: 12),
            ],
            if (insights == null && _error == null)
              const Padding(
                padding: EdgeInsets.symmetric(vertical: 48),
                child: Center(child: CircularProgressIndicator()),
              )
            else if (insights != null) ...[
              _totals(context, insights),
              const SizedBox(height: 12),
              _channelsCard(context, insights),
              const SizedBox(height: 12),
              _tunnelCard(context, insights),
              const SizedBox(height: 12),
              _modelsCard(context, insights),
              const SizedBox(height: 12),
              _budgetCard(context),
              const SizedBox(height: 12),
              _roiCard(context),
              BotHealthCard(client: widget.app.client, days: _days),
              StorageHealthCard(client: widget.app.client),
              if (insights.resources != null) ...[
                const SizedBox(height: 12),
                _loadCard(context, insights.resources!),
              ],
              const SizedBox(height: 12),
              Text(
                'Last ${insights.days} days. Counts and sizes only, never message text.',
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ],
          ],
        ),
      ),
    );
  }

  Widget _totals(BuildContext context, UsageInsights insights) {
    final report = _report;
    final tokens = report?.totals.totalTokens ?? insights.tokens;
    return Row(
      key: const Key('usage-totals'),
      children: [
        Expanded(
          child: _StatTile(
            label: 'Replies',
            value: formatCount(insights.replies),
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: _StatTile(label: 'Tokens', value: formatCount(tokens)),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: _StatTile(
            label: 'Tool runs',
            value: formatCount(report?.toolRuns ?? 0),
          ),
        ),
      ],
    );
  }

  Widget _channelsCard(BuildContext context, UsageInsights insights) {
    final total = insights.replies;
    return _Card(
      title: 'Where you talk to your bots',
      child: insights.channels.isEmpty
          ? const Text('No turns in this period.')
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                for (final c in insights.channels)
                  _ChannelRow(channel: c, total: total),
              ],
            ),
    );
  }

  Widget _tunnelCard(BuildContext context, UsageInsights insights) {
    final tunnel = insights.tunnel;
    final theme = Theme.of(context);
    final idle = tunnel.tunnels == 0 && tunnel.totalCalls == 0;
    return _Card(
      title: 'PC tunnel',
      trailing: Chip(
        avatar: Icon(
          insights.relayOnline ? Icons.link : Icons.link_off,
          size: 16,
        ),
        label: Text(insights.relayOnline ? 'Relaying' : 'Not relaying'),
      ),
      child: idle
          ? const Text(
              'Nothing went through this PC in this period. Turn the network '
              'relay on in the desktop app to use it.',
            )
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: _StatTile(
                        label: 'Model calls via this PC',
                        value: '${tunnel.relayedPercent}%',
                        caption:
                            '${formatCount(tunnel.relayedCalls)} of '
                            '${formatCount(tunnel.totalCalls)}',
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: _StatTile(
                        label: 'Downloaded and sent',
                        value: humanBytes(tunnel.bytes),
                      ),
                    ),
                  ],
                ),
                if (tunnel.perDay.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  Text('Traffic per day', style: theme.textTheme.labelLarge),
                  const SizedBox(height: 4),
                  _TrafficBars(days: tunnel.perDay),
                ],
                if (tunnel.perHost.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  Text('By host', style: theme.textTheme.labelLarge),
                  for (final h in tunnel.perHost)
                    ListTile(
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      title: Text(h.host, overflow: TextOverflow.ellipsis),
                      subtitle: Text(
                        '${formatCount(h.tunnels)} tunnels · '
                        'avg ${h.avgSeconds} s',
                      ),
                      trailing: Text(humanBytes(h.bytes)),
                    ),
                ],
              ],
            ),
    );
  }

  Widget _modelsCard(BuildContext context, UsageInsights insights) {
    return _Card(
      title: 'Model speed and reliability',
      child: insights.models.isEmpty
          ? const Text('No model calls in this period.')
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                for (final m in insights.models)
                  ListTile(
                    key: ValueKey('model-${m.provider}-${m.model}'),
                    dense: true,
                    contentPadding: EdgeInsets.zero,
                    title: Text(
                      m.model.isEmpty ? 'Unnamed model' : m.model,
                      overflow: TextOverflow.ellipsis,
                    ),
                    subtitle: Text(
                      '${m.provider.isEmpty ? 'provider' : m.provider} · '
                      '${formatCount(m.calls)} calls · '
                      'avg ${humanLatency(m.avgLatencyMs)} · '
                      'slowest 5% ${humanLatency(m.p95LatencyMs)} · '
                      '${m.relayedPercent}% via PC · '
                      '${m.failovers} failovers',
                    ),
                  ),
              ],
            ),
    );
  }

  /// Budget policy card (0.75.4): status, mode switch, monthly budget and
  /// the fallback route. Interactive chat always stays available; the
  /// breaker only ever gates scheduled routines.
  Widget _budgetCard(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final budget = _budget;
    return _Card(
      key: const Key('budget-card'),
      title: 'Budget policy',
      trailing: budget == null
          ? null
          : Chip(
              label: Text(budgetStatusLabel(budget.status)),
              backgroundColor: switch (budget.status) {
                'critical' => scheme.errorContainer,
                'warning' => scheme.tertiaryContainer,
                _ => scheme.primaryContainer,
              },
            ),
      child: budget == null
          ? Text(
              _loading
                  ? 'Loading budget\u2026'
                  : 'Budget endpoints are not available on this server.',
            )
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  budget.budgetCents > 0
                      ? '${formatCents(budget.spentCents)} of '
                            '${formatCents(budget.budgetCents)} this month · '
                            '${budgetPercent(budget.spentCents, budget.budgetCents)}%'
                      : 'No monthly budget set — the breaker is off.',
                  style: theme.textTheme.bodySmall,
                ),
                const SizedBox(height: 12),
                Text(
                  'At 100% of the budget',
                  style: theme.textTheme.labelLarge,
                ),
                const SizedBox(height: 4),
                SegmentedButton<String>(
                  key: const Key('budget-mode'),
                  segments: [
                    for (final mode in budgetModes)
                      ButtonSegment(
                        value: mode,
                        label: Text(budgetModeLabel(mode)),
                      ),
                  ],
                  selected: {_budgetMode},
                  onSelectionChanged: _savingBudget
                      ? null
                      : (selection) => setState(() {
                          _budgetMode = selection.first;
                          _budgetFormError = null;
                          _budgetFormDirty = true;
                        }),
                ),
                const SizedBox(height: 12),
                TextField(
                  key: const Key('budget-dollars'),
                  controller: _budgetDollars,
                  enabled: !_savingBudget,
                  keyboardType: const TextInputType.numberWithOptions(
                    decimal: true,
                  ),
                  decoration: const InputDecoration(
                    labelText: 'Monthly budget (USD; empty disables)',
                    hintText: '50.00',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                  onChanged: (_) => setState(() {
                    _budgetFormError = null;
                    _budgetFormDirty = true;
                  }),
                ),
                if (_budgetMode == 'downgrade_routines') ...[
                  const SizedBox(height: 8),
                  TextField(
                    key: const Key('budget-fallback-provider'),
                    controller: _fbProvider,
                    enabled: !_savingBudget,
                    decoration: const InputDecoration(
                      labelText: 'Fallback route provider',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    onChanged: (_) => setState(() {
                      _budgetFormError = null;
                      _budgetFormDirty = true;
                    }),
                  ),
                  const SizedBox(height: 8),
                  TextField(
                    key: const Key('budget-fallback-model'),
                    controller: _fbModel,
                    enabled: !_savingBudget,
                    decoration: const InputDecoration(
                      labelText: 'Fallback route model',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    onChanged: (_) => setState(() {
                      _budgetFormError = null;
                      _budgetFormDirty = true;
                    }),
                  ),
                ],
                const SizedBox(height: 8),
                Text(
                  'At 80% you get a warning; at 100% the mode above applies '
                  'to scheduled routines. Interactive chat always stays '
                  'available.',
                  style: theme.textTheme.bodySmall,
                ),
                if (_budgetFormError != null) ...[
                  const SizedBox(height: 8),
                  Text(
                    _budgetFormError!,
                    key: const Key('budget-form-error'),
                    style: theme.textTheme.bodySmall
                        ?.copyWith(color: scheme.error),
                  ),
                ],
                const SizedBox(height: 12),
                Align(
                  alignment: Alignment.centerRight,
                  child: FilledButton.icon(
                    key: const Key('budget-save'),
                    onPressed: _savingBudget ? null : _saveBudget,
                    icon: _savingBudget
                        ? const SizedBox(
                            width: 16,
                            height: 16,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.save, size: 18),
                    label: Text(
                      _savingBudget ? 'Saving\u2026' : 'Save policy',
                    ),
                  ),
                ),
              ],
            ),
    );
  }

  /// Cost / cache-hit leaderboard per bot and per routine, plus the
  /// tool-pack footprint advisor (0.75.4).
  Widget _roiCard(BuildContext context) {
    final theme = Theme.of(context);
    final roi = _roi;
    final footprint = _footprint;
    return _Card(
      key: const Key('roi-card'),
      title: 'Cost & cache-hit leaderboard',
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (roi == null)
            Text(
              _loading
                  ? 'Loading route ROI\u2026'
                  : 'Route ROI endpoints are not available on this server.',
            )
          else if (roi.isEmpty)
            const Text('No route metrics in this period yet.')
          else ...[
            if (roi.perBot.isNotEmpty) ...[
              Text('Per bot', style: theme.textTheme.labelLarge),
              for (final entry in roi.perBot)
                _RoiTile(entry: entry, key: Key('roi-bot-${entry.name}')),
            ],
            if (roi.perRoutine.isNotEmpty) ...[
              const SizedBox(height: 8),
              Text('Per routine', style: theme.textTheme.labelLarge),
              for (final entry in roi.perRoutine)
                _RoiTile(
                  entry: entry,
                  key: Key('roi-routine-${entry.name}'),
                ),
            ],
          ],
          if (footprint != null && footprint.bots.isNotEmpty) ...[
            const SizedBox(height: 12),
            Text('Tool-pack footprint', style: theme.textTheme.labelLarge),
            for (final bot in footprint.bots)
              ListTile(
                key: Key('footprint-${bot.bot}'),
                dense: true,
                contentPadding: EdgeInsets.zero,
                title: Text(bot.bot, overflow: TextOverflow.ellipsis),
                subtitle: Text(
                  'packs: ${bot.packs.join(', ')} · '
                  '~${formatCount(bot.estPackTokens)} tokens/turn · '
                  '${formatCount(bot.preloadedTools)} tools',
                ),
                trailing: Text(
                  bot.prunable
                      ? '${bot.unusedTools.length} unused · strict_tools candidate'
                      : bot.strictTools
                      ? 'strict_tools on'
                      : 'all pack tools used',
                  style: theme.textTheme.bodySmall,
                  textAlign: TextAlign.end,
                ),
              ),
          ],
        ],
      ),
    );
  }

  Widget _loadCard(BuildContext context, List<InsightResourceSample> samples) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    if (samples.isEmpty) {
      return _Card(
        title: 'Server load',
        child: const Text(
          'Sampling every 5 minutes since the server started. Check back soon.',
        ),
      );
    }
    final cpu = [for (final s in samples) s.cpuPercent];
    final memory = [for (final s in samples) s.memoryPercent];
    return _Card(
      title: 'Server load',
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _Spark(
            label: 'CPU',
            values: cpu,
            color: scheme.primary,
            gridColor: scheme.outlineVariant,
          ),
          const SizedBox(height: 12),
          _Spark(
            label: 'Memory',
            values: memory,
            color: scheme.tertiary,
            gridColor: scheme.outlineVariant,
          ),
        ],
      ),
    );
  }
}

class _Card extends StatelessWidget {
  const _Card({required this.title, required this.child, this.trailing, super.key});

  final String title;
  final Widget child;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return Card(
      margin: EdgeInsets.zero,
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    title,
                    style: Theme.of(context).textTheme.titleMedium,
                  ),
                ),
                ?trailing,
              ],
            ),
            const SizedBox(height: 8),
            child,
          ],
        ),
      ),
    );
  }
}

class _StatTile extends StatelessWidget {
  const _StatTile({required this.label, required this.value, this.caption});

  final String label;
  final String value;
  final String? caption;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Semantics(
      label: caption == null ? '$label, $value' : '$label, $value, $caption',
      child: Container(
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: theme.colorScheme.surfaceContainerHighest.withValues(
            alpha: 0.5,
          ),
          borderRadius: BorderRadius.circular(12),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(value, style: theme.textTheme.titleLarge),
            Text(label, style: theme.textTheme.bodySmall),
            if (caption != null)
              Text(caption!, style: theme.textTheme.bodySmall),
          ],
        ),
      ),
    );
  }
}

/// One leaderboard row: name, cost, tokens, cache hit, latency, failovers.
class _RoiTile extends StatelessWidget {
  const _RoiTile({required this.entry, super.key});

  final RouteRoiEntry entry;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return ListTile(
      dense: true,
      contentPadding: EdgeInsets.zero,
      title: Text(
        entry.name.isEmpty ? 'Unnamed' : entry.name,
        overflow: TextOverflow.ellipsis,
      ),
      subtitle: Text(
        '${formatCount(entry.totalTokens)} tokens · '
        '${entry.cacheHitPercent}% cache hit · '
        'p50 ${humanLatency(entry.latencyP50Ms)} · '
        'p95 ${humanLatency(entry.latencyP95Ms)} · '
        '${entry.failoverCount} failovers',
      ),
      trailing: Text(
        formatCents(entry.costCents),
        style: theme.textTheme.bodyMedium?.copyWith(
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }
}

class _ChannelRow extends StatelessWidget {
  const _ChannelRow({required this.channel, required this.total});

  final InsightChannel channel;
  final int total;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final share = sharePercent(channel.turns, total);
    final label = channelLabel(channel.channel);
    return Semantics(
      label: '$label, ${channel.turns} replies, $share percent',
      excludeSemantics: true,
      child: Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(child: Text(label)),
                Text('${formatCount(channel.turns)} · $share%'),
              ],
            ),
            const SizedBox(height: 4),
            LinearProgressIndicator(
              value: share / 100,
              minHeight: 8,
              borderRadius: BorderRadius.circular(4),
            ),
            Text(
              '${formatCount(channel.tokens)} tokens',
              style: theme.textTheme.bodySmall,
            ),
          ],
        ),
      ),
    );
  }
}

/// Bars for the tunnel's traffic per day, scaled to the busiest day.
class _TrafficBars extends StatelessWidget {
  const _TrafficBars({required this.days});

  final List<InsightTunnelDay> days;

  @override
  Widget build(BuildContext context) {
    final peak = days.fold<int>(0, (m, d) => d.bytes > m ? d.bytes : m);
    final heights = [for (final d in days) peak == 0 ? 0.0 : d.bytes / peak];
    final total = days.fold<int>(0, (sum, d) => sum + d.bytes);
    return Semantics(
      label: 'Traffic per day, ${humanBytes(total)} in total',
      image: true,
      child: SizedBox(
        height: 56,
        width: double.infinity,
        child: CustomPaint(
          painter: _BarsPainter(
            values: heights,
            color: Theme.of(context).colorScheme.primary,
          ),
        ),
      ),
    );
  }
}

class _Spark extends StatelessWidget {
  const _Spark({
    required this.label,
    required this.values,
    required this.color,
    required this.gridColor,
  });

  final String label;
  final List<double> values;
  final Color color;
  final Color gridColor;

  @override
  Widget build(BuildContext context) {
    final latest = values.isEmpty ? 0 : values.last.round();
    return Semantics(
      label: '$label over time, latest $latest percent',
      image: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(child: Text(label)),
              Text('$latest%'),
            ],
          ),
          SizedBox(
            height: 56,
            width: double.infinity,
            child: CustomPaint(
              painter: _SparkPainter(
                values: values,
                color: color,
                gridColor: gridColor,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// A line through 0 to 100 percent values, oldest on the left.
class _SparkPainter extends CustomPainter {
  const _SparkPainter({
    required this.values,
    required this.color,
    required this.gridColor,
  });

  final List<double> values;
  final Color color;
  final Color gridColor;

  @override
  void paint(Canvas canvas, Size size) {
    canvas.drawLine(
      Offset(0, size.height),
      Offset(size.width, size.height),
      Paint()
        ..color = gridColor
        ..strokeWidth = 1,
    );
    if (values.length < 2) {
      return;
    }
    final step = size.width / (values.length - 1);
    final path = Path();
    for (var i = 0; i < values.length; i++) {
      final level = values[i].clamp(0.0, 100.0).toDouble() / 100.0;
      final point = Offset(
        i.toDouble() * step,
        size.height - level * size.height,
      );
      if (i == 0) {
        path.moveTo(point.dx, point.dy);
      } else {
        path.lineTo(point.dx, point.dy);
      }
    }
    canvas.drawPath(
      path,
      Paint()
        ..color = color
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2
        ..strokeJoin = StrokeJoin.round,
    );
  }

  @override
  bool shouldRepaint(_SparkPainter old) {
    return old.values != values ||
        old.color != color ||
        old.gridColor != gridColor;
  }
}

/// Vertical bars; each value is 0 to 1 of the full height.
class _BarsPainter extends CustomPainter {
  const _BarsPainter({required this.values, required this.color});

  final List<double> values;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (values.isEmpty) {
      return;
    }
    final gap = values.length > 30 ? 1.0 : 3.0;
    final width = (size.width - gap * (values.length - 1)) / values.length;
    final barWidth = width < 1 ? 1.0 : width;
    final paint = Paint()..color = color;
    for (var i = 0; i < values.length; i++) {
      final level = values[i].clamp(0.0, 1.0).toDouble();
      final scaled = level * size.height;
      final height = scaled < 2 ? 2.0 : scaled;
      final rect = Rect.fromLTWH(
        i.toDouble() * (barWidth + gap),
        size.height - height,
        barWidth,
        height,
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(2)),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(_BarsPainter old) {
    return old.values != values || old.color != color;
  }
}
