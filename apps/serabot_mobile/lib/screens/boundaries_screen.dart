import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../governance_models.dart';
import '../widgets.dart';
import 'evals_screen.dart';

/// UID-scoped Named Action Boundary Rules with dry-run audit simulator
/// (`GET/POST /v1/boundaries`, `PUT/DELETE /v1/boundaries/{id}`,
/// `POST /v1/boundaries/dry-run`, server `0.75.1`, mobile parity `0.75.2`).
class BoundariesScreen extends StatefulWidget {
  const BoundariesScreen({super.key, required this.app});
  final AppState app;

  @override
  State<BoundariesScreen> createState() => _BoundariesScreenState();
}

class _BoundariesScreenState extends State<BoundariesScreen> {
  List<BoundaryRule> _rules = const [];
  bool _loading = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final rows = await widget.app.client.listBoundaries();
      if (!mounted) return;
      setState(() {
        _rules = rows;
        _loading = false;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _loading = false;
        });
      }
    }
  }

  Future<void> _toggleRule(BoundaryRule rule, bool enabled) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.updateBoundary(
        rule.id,
        rule.toInput(overrideEnabled: enabled),
      );
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _deleteRule(BoundaryRule rule) async {
    final ok = await confirmAction(
      context,
      title: 'Delete boundary rule?',
      message: 'Remove "${rule.name}"?',
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deleteBoundary(rule.id);
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openEditor({BoundaryRule? existing}) async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _BoundaryEditorSheet(
        client: widget.app.client,
        existing: existing,
      ),
    );
    if (saved == true) {
      await _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Action Boundaries'),
        actions: [
          IconButton(
            key: const Key('boundaries-open-evals'),
            tooltip: 'Guardrail Evals',
            onPressed: () => Navigator.of(context).push(
              MaterialPageRoute<void>(
                builder: (_) => EvalsScreen(app: widget.app),
              ),
            ),
            icon: const Icon(Icons.verified_user_outlined),
          ),
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading || _busy ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      floatingActionButton: FloatingActionButton.extended(
        heroTag: null,
        key: const Key('add-boundary-btn'),
        onPressed: _busy ? null : () => _openEditor(),
        icon: const Icon(Icons.add_moderator),
        label: const Text('New rule'),
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: _loading
            ? const Center(child: CircularProgressIndicator())
            : ListView(
                padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
                children: [
                  Text(
                    'Deny-before-allow rules evaluated before every tool call — overriding YOLO and standing grants.',
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                          color: scheme.onSurfaceVariant,
                        ),
                  ),
                  const SizedBox(height: 12),
                  if (_error != null) ...[
                    ErrorBanner(_error!, onRetry: _load),
                    const SizedBox(height: 12),
                  ],
                  if (_rules.isEmpty && _error == null)
                    const Padding(
                      padding: EdgeInsets.only(top: 64),
                      child: Center(
                        child: Text(
                          'No boundary rules saved yet. Tap "New rule" to add one and dry-run against audit history.',
                          textAlign: TextAlign.center,
                        ),
                      ),
                    ),
                  for (final rule in _rules)
                    Card(
                      key: Key('boundary-${rule.id}'),
                      margin: const EdgeInsets.only(bottom: 10),
                      child: Padding(
                        padding: const EdgeInsets.all(14),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Row(
                              children: [
                                Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 8,
                                    vertical: 3,
                                  ),
                                  decoration: BoxDecoration(
                                    color: rule.isDeny
                                        ? scheme.errorContainer
                                        : scheme.tertiaryContainer,
                                    borderRadius: BorderRadius.circular(8),
                                  ),
                                  child: Text(
                                    rule.isDeny ? 'Deny' : 'Require approval',
                                    style: Theme.of(context)
                                        .textTheme
                                        .labelSmall
                                        ?.copyWith(
                                          color: rule.isDeny
                                              ? scheme.onErrorContainer
                                              : scheme.onTertiaryContainer,
                                          fontWeight: FontWeight.w700,
                                        ),
                                  ),
                                ),
                                const SizedBox(width: 8),
                                Expanded(
                                  child: Text(
                                    rule.name,
                                    style: Theme.of(context).textTheme.titleSmall,
                                    overflow: TextOverflow.ellipsis,
                                  ),
                                ),
                                Switch(
                                  value: rule.enabled,
                                  onChanged: _busy
                                      ? null
                                      : (v) => _toggleRule(rule, v),
                                ),
                              ],
                            ),
                            if (rule.description.isNotEmpty) ...[
                              const SizedBox(height: 4),
                              Text(
                                rule.description,
                                style: Theme.of(context).textTheme.bodySmall,
                              ),
                            ],
                            const SizedBox(height: 6),
                            Wrap(
                              spacing: 6,
                              runSpacing: 6,
                              children: [
                                Chip(label: Text('bot: ${rule.botPattern}')),
                                Chip(label: Text('tool: ${rule.toolPattern}')),
                                if (rule.hostPattern.isNotEmpty)
                                  Chip(label: Text('host: ${rule.hostPattern}')),
                                if (rule.argContains.isNotEmpty)
                                  Chip(label: Text('arg: ${rule.argContains}')),
                                Chip(
                                  label: Text(
                                    rule.hitCount == 1
                                        ? '1 hit'
                                        : '${rule.hitCount} hits',
                                  ),
                                ),
                              ],
                            ),
                            const SizedBox(height: 8),
                            Row(
                              children: [
                                TextButton.icon(
                                  onPressed: _busy
                                      ? null
                                      : () => _openEditor(existing: rule),
                                  icon: const Icon(Icons.edit_outlined, size: 16),
                                  label: const Text('Edit'),
                                ),
                                TextButton.icon(
                                  onPressed:
                                      _busy ? null : () => _deleteRule(rule),
                                  icon: Icon(
                                    Icons.delete_outline,
                                    size: 16,
                                    color: scheme.error,
                                  ),
                                  label: Text(
                                    'Delete',
                                    style: TextStyle(color: scheme.error),
                                  ),
                                ),
                              ],
                            ),
                          ],
                        ),
                      ),
                    ),
                  const SizedBox(height: 8),
                  _TurnLimitsCard(client: widget.app.client),
                ],
              ),
      ),
    );
  }
}

class _TurnLimitsCard extends StatefulWidget {
  const _TurnLimitsCard({required this.client});

  final ApiClient client;

  @override
  State<_TurnLimitsCard> createState() => _TurnLimitsCardState();
}

class _TurnLimitsCardState extends State<_TurnLimitsCard> {
  final TextEditingController _callsCtrl = TextEditingController();
  final TextEditingController _roundsCtrl = TextEditingController();
  TurnLimitsConfig? _config;
  bool _loading = true;
  bool _busy = false;
  String? _status;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _callsCtrl.dispose();
    _roundsCtrl.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final cfg = await widget.client.getTurnLimits();
      if (!mounted) return;
      _applyConfig(cfg);
    } catch (_) {
      // Older servers or boundary-only mock clients may not expose turn-limits yet.
      if (mounted) {
        setState(() => _loading = false);
      }
    }
  }

  void _applyConfig(TurnLimitsConfig cfg) {
    _callsCtrl.text = '${cfg.maxToolCallsPerTurn}';
    _roundsCtrl.text = '${cfg.maxToolRounds}';
    setState(() {
      _config = cfg;
      _loading = false;
    });
  }

  Future<void> _save() async {
    final calls = int.tryParse(_callsCtrl.text.trim());
    final rounds = int.tryParse(_roundsCtrl.text.trim());
    if (calls == null || calls <= 0 || rounds == null || rounds <= 0) {
      setState(() => _status = 'Enter positive integers for both limits.');
      return;
    }
    setState(() {
      _busy = true;
      _status = null;
    });
    try {
      final updated = await widget.client.updateTurnLimits(
        maxToolCallsPerTurn: calls,
        maxToolRounds: rounds,
      );
      if (!mounted) return;
      _applyConfig(updated);
      setState(() => _status = 'Turn safety limits updated.');
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _status = e.messageForUser());
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _reset() async {
    setState(() {
      _busy = true;
      _status = null;
    });
    try {
      final reset = await widget.client.resetTurnLimits();
      if (!mounted) return;
      _applyConfig(reset);
      setState(() => _status = 'Turn safety limits reset to defaults.');
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _status = e.messageForUser());
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final cfg = _config;
    return Card(
      key: const Key('turn-limits-card'),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Icon(Icons.tune_outlined, size: 18),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    'Turn Safety Limits',
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                ),
                if (cfg != null && cfg.overridden)
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 8,
                      vertical: 2,
                    ),
                    decoration: BoxDecoration(
                      color: scheme.secondaryContainer,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: Text(
                      'Custom',
                      style: Theme.of(context).textTheme.labelSmall?.copyWith(
                        color: scheme.onSecondaryContainer,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              cfg == null
                  ? 'Per-turn tool-call and iteration ceilings.'
                  : 'Default: ${cfg.defaultToolCallsPerTurn} calls / '
                      '${cfg.defaultToolRounds} rounds · Ceiling: '
                      '${cfg.ceilingToolCallsPerTurn} / ${cfg.ceilingToolRounds}',
              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: 10),
            Row(
              children: [
                Expanded(
                  child: TextField(
                    key: const Key('turn-limits-calls'),
                    controller: _callsCtrl,
                    enabled: !_busy && !_loading,
                    keyboardType: TextInputType.number,
                    decoration: const InputDecoration(
                      labelText: 'Max tool calls / turn',
                    ),
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: TextField(
                    key: const Key('turn-limits-rounds'),
                    controller: _roundsCtrl,
                    enabled: !_busy && !_loading,
                    keyboardType: TextInputType.number,
                    decoration: const InputDecoration(
                      labelText: 'Max tool rounds',
                    ),
                  ),
                ),
              ],
            ),
            if (_status != null) ...[
              const SizedBox(height: 8),
              Text(
                _status!,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                  color: scheme.primary,
                ),
              ),
            ],
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                FilledButton.tonal(
                  key: const Key('turn-limits-save'),
                  onPressed: _busy || _loading ? null : _save,
                  child: const Text('Save'),
                ),
                OutlinedButton(
                  key: const Key('turn-limits-reset'),
                  onPressed: _busy || _loading ? null : _reset,
                  child: const Text('Reset defaults'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _BoundaryEditorSheet extends StatefulWidget {
  const _BoundaryEditorSheet({required this.client, this.existing});

  final ApiClient client;
  final BoundaryRule? existing;

  @override
  State<_BoundaryEditorSheet> createState() => _BoundaryEditorSheetState();
}

class _BoundaryEditorSheetState extends State<_BoundaryEditorSheet> {
  late final TextEditingController _name;
  late final TextEditingController _desc;
  late final TextEditingController _bot;
  late final TextEditingController _tool;
  late final TextEditingController _host;
  late final TextEditingController _arg;
  String _action = 'deny';
  bool _enabled = true;
  bool _busy = false;
  String? _error;
  BoundaryDryRunReport? _dryRun;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    _name = TextEditingController(text: e?.name ?? '');
    _desc = TextEditingController(text: e?.description ?? '');
    _bot = TextEditingController(text: e?.botPattern ?? '*');
    _tool = TextEditingController(text: e?.toolPattern ?? '*');
    _host = TextEditingController(text: e?.hostPattern ?? '');
    _arg = TextEditingController(text: e?.argContains ?? '');
    _action = e?.action ?? 'deny';
    _enabled = e?.enabled ?? true;
  }

  @override
  void dispose() {
    _name.dispose();
    _desc.dispose();
    _bot.dispose();
    _tool.dispose();
    _host.dispose();
    _arg.dispose();
    super.dispose();
  }

  BoundaryRuleInput _buildInput() => BoundaryRuleInput(
        name: _name.text,
        description: _desc.text,
        enabled: _enabled,
        botPattern: _bot.text,
        toolPattern: _tool.text,
        argContains: _arg.text,
        hostPattern: _host.text,
        action: _action,
      );

  Future<void> _simulate() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final report = await widget.client.dryRunBoundary(_buildInput());
      if (!mounted) return;
      setState(() {
        _dryRun = report;
        _busy = false;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  Future<void> _save() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final existing = widget.existing;
      if (existing == null) {
        await widget.client.createBoundary(_buildInput());
      } else {
        await widget.client.updateBoundary(existing.id, _buildInput());
      }
      if (!mounted) return;
      Navigator.of(context).pop(true);
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final inset = MediaQuery.viewInsetsOf(context).bottom;
    return Padding(
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + inset),
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              widget.existing == null ? 'New boundary rule' : 'Edit boundary rule',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 12),
            if (_error != null) ...[
              ErrorBanner(_error!),
              const SizedBox(height: 8),
            ],
            TextField(
              key: const Key('boundary-name-input'),
              controller: _name,
              decoration: const InputDecoration(labelText: 'Rule name'),
            ),
            const SizedBox(height: 8),
            SegmentedButton<String>(
              segments: const [
                ButtonSegment(value: 'deny', label: Text('Deny (block)')),
                ButtonSegment(
                  value: 'require_approval',
                  label: Text('Require approval'),
                ),
              ],
              selected: {_action},
              onSelectionChanged: (s) => setState(() => _action = s.first),
            ),
            const SizedBox(height: 8),
            Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: _bot,
                    decoration: const InputDecoration(labelText: 'Bot glob (*)'),
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: TextField(
                    controller: _tool,
                    decoration: const InputDecoration(
                      labelText: 'Tool glob (mail_*)',
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _host,
              decoration: const InputDecoration(
                labelText: 'Host/domain glob (optional, e.g. *competitor.com)',
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _arg,
              decoration: const InputDecoration(
                labelText: 'Argument keyword match (optional)',
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _desc,
              decoration: const InputDecoration(
                labelText: 'Description (optional)',
              ),
            ),
            if (_dryRun != null) ...[
              const SizedBox(height: 12),
              Card(
                key: const Key('boundary-dry-run-result'),
                child: Padding(
                  padding: const EdgeInsets.all(10),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        'Dry-run scanned ${_dryRun!.scanned} events: ${_dryRun!.matchedCount} matched.',
                        style: Theme.of(context).textTheme.labelMedium,
                      ),
                      for (final m in _dryRun!.matches.take(5))
                        Padding(
                          padding: const EdgeInsets.only(top: 6),
                          child: Text(
                            '${m.tool.isEmpty ? m.event : m.tool} · ${shortTime(m.at)} — ${m.preview}',
                            style: Theme.of(context).textTheme.bodySmall,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            ],
            const SizedBox(height: 14),
            Row(
              children: [
                OutlinedButton(
                  key: const Key('boundary-dry-run-btn'),
                  onPressed: _busy ? null : _simulate,
                  child: const Text('Dry Run'),
                ),
                const Spacer(),
                TextButton(
                  onPressed: _busy ? null : () => Navigator.of(context).pop(false),
                  child: const Text('Cancel'),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  key: const Key('boundary-save-btn'),
                  onPressed: _busy ? null : _save,
                  child: const Text('Save'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
