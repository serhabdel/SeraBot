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
                  const SizedBox(height: 8),
                  _GovernanceProfilesCard(client: widget.app.client),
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

/// Governance Profiles card (0.75.6, Pillar 3): list saved profiles, export
/// current state as TOML, import TOML, and apply with dry-run diff preview.
class _GovernanceProfilesCard extends StatefulWidget {
  const _GovernanceProfilesCard({required this.client});

  final ApiClient client;

  @override
  State<_GovernanceProfilesCard> createState() =>
      _GovernanceProfilesCardState();
}

class _GovernanceProfilesCardState extends State<_GovernanceProfilesCard> {
  List<GovernanceProfileRecord> _profiles = const [];
  bool _loading = true;
  bool _busy = false;
  String? _error;
  String? _notice;
  GovernanceApplyReport? _preview;
  String? _previewProfileId;
  String? _exportedToml;

  final TextEditingController _nameCtrl = TextEditingController();
  final TextEditingController _descCtrl = TextEditingController();
  final TextEditingController _importTomlCtrl = TextEditingController();
  final TextEditingController _importNameCtrl = TextEditingController();

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _nameCtrl.dispose();
    _descCtrl.dispose();
    _importTomlCtrl.dispose();
    _importNameCtrl.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final rows = await widget.client.listGovernanceProfiles();
      if (!mounted) return;
      setState(() {
        _profiles = rows;
        _loading = false;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _loading = false;
        });
      }
    } catch (_) {
      // Older servers may not expose governance profiles yet.
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _exportCurrent() async {
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      final result = await widget.client.exportCurrentGovernance();
      if (!mounted) return;
      setState(() {
        _exportedToml = result.toml;
        _busy = false;
        _notice = 'Current governance state exported as TOML below.';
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

  Future<void> _saveCurrentAsProfile() async {
    final name = _nameCtrl.text.trim();
    if (name.isEmpty) {
      setState(() => _error = 'Enter a profile name.');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      await widget.client.createGovernanceProfileFromCurrent(
        name: name,
        description: _descCtrl.text.trim(),
      );
      if (!mounted) return;
      _nameCtrl.clear();
      _descCtrl.clear();
      setState(() {
        _busy = false;
        _notice = 'Profile saved from current governance state.';
      });
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  Future<void> _importToml() async {
    final name = _importNameCtrl.text.trim();
    final toml = _importTomlCtrl.text.trim();
    if (name.isEmpty || toml.isEmpty) {
      setState(() => _error = 'Enter a profile name and a TOML document.');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      await widget.client.importGovernanceProfile(name: name, toml: toml);
      if (!mounted) return;
      _importNameCtrl.clear();
      _importTomlCtrl.clear();
      setState(() {
        _busy = false;
        _notice = 'TOML profile imported.';
      });
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  Future<void> _previewProfile(GovernanceProfileRecord profile) async {
    setState(() {
      _busy = true;
      _error = null;
      _preview = null;
      _previewProfileId = null;
    });
    try {
      final report = await widget.client.applyGovernanceProfile(
        profile.id,
        dryRun: true,
      );
      if (!mounted) return;
      setState(() {
        _preview = report;
        _previewProfileId = profile.id;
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

  Future<void> _applyProfile(String id, {required bool dryRun}) async {
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      final report = await widget.client.applyGovernanceProfile(
        id,
        dryRun: dryRun,
      );
      if (!mounted) return;
      setState(() {
        _busy = false;
        if (dryRun) {
          _preview = report;
          _previewProfileId = id;
        } else {
          _preview = null;
          _previewProfileId = null;
          _notice =
              'Profile applied: ${report.applied} changes, ${report.skipped} skipped.';
        }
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

  Future<void> _deleteProfile(GovernanceProfileRecord profile) async {
    final ok = await confirmAction(
      context,
      title: 'Delete profile?',
      message: 'Remove "${profile.name}"?',
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.client.deleteGovernanceProfile(profile.id);
      if (!mounted) return;
      setState(() {
        _busy = false;
        _notice = 'Profile "${profile.name}" deleted.';
      });
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  Future<void> _exportProfile(GovernanceProfileRecord profile) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final detail = await widget.client.getGovernanceProfile(profile.id);
      if (!mounted) return;
      setState(() {
        _exportedToml = detail.toml;
        _busy = false;
        _notice = 'Profile "${profile.name}" exported as TOML below.';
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

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final preview = _preview;
    return Card(
      key: const Key('governance-profiles-card'),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Icon(Icons.folder_shared_outlined, size: 18),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    'Governance Profiles',
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                ),
                IconButton(
                  key: const Key('governance-profiles-refresh'),
                  tooltip: 'Refresh',
                  onPressed: _busy ? null : _load,
                  icon: const Icon(Icons.refresh, size: 18),
                ),
              ],
            ),
            const SizedBox(height: 4),
            Text(
              'Save boundary rules, safety evals, bot tool configs and turn limits as a portable TOML profile. Share repeatable team templates.',
              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
            ),
            const SizedBox(height: 10),
            if (_error != null) ...[
              ErrorBanner(_error!),
              const SizedBox(height: 8),
            ],
            if (_notice != null) ...[
              Text(
                _notice!,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: scheme.primary,
                    ),
              ),
              const SizedBox(height: 8),
            ],
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                FilledButton.tonal(
                  key: const Key('governance-export-current'),
                  onPressed: _busy ? null : _exportCurrent,
                  child: const Text('Export current as TOML'),
                ),
              ],
            ),
            if (_exportedToml != null) ...[
              const SizedBox(height: 8),
              Container(
                key: const Key('governance-exported-toml'),
                width: double.infinity,
                padding: const EdgeInsets.all(10),
                decoration: BoxDecoration(
                  color: scheme.surfaceContainerHighest,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: SelectableText(
                  _exportedToml!,
                  style: Theme.of(context).textTheme.bodySmall?.copyWith(
                        fontFamily: 'monospace',
                      ),
                  maxLines: 12,
                ),
              ),
            ],
            const SizedBox(height: 12),
            if (_loading)
              const Center(child: CircularProgressIndicator())
            else if (_profiles.isEmpty)
              const Padding(
                padding: EdgeInsets.symmetric(vertical: 8),
                child: Text('No governance profiles saved yet.'),
              )
            else
              for (final profile in _profiles)
                Card(
                  key: Key('governance-profile-${profile.id}'),
                  margin: const EdgeInsets.only(bottom: 8),
                  child: Padding(
                    padding: const EdgeInsets.all(10),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          profile.name,
                          style: Theme.of(context).textTheme.titleSmall,
                        ),
                        const SizedBox(height: 2),
                        Text(
                          '${profile.summary.boundaryRules} rules · '
                          '${profile.summary.safetyEvalCases} evals · '
                          '${profile.summary.botConfigs} bots'
                          '${profile.summary.turnLimits ? ' · turn limits' : ''}',
                          style: Theme.of(context).textTheme.bodySmall?.copyWith(
                                color: scheme.onSurfaceVariant,
                              ),
                        ),
                        if (profile.description.isNotEmpty) ...[
                          const SizedBox(height: 2),
                          Text(
                            profile.description,
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ],
                        const SizedBox(height: 6),
                        Wrap(
                          spacing: 4,
                          runSpacing: 4,
                          children: [
                            TextButton(
                              key: Key('governance-profile-export-${profile.id}'),
                              onPressed: _busy
                                  ? null
                                  : () => _exportProfile(profile),
                              child: const Text('Export'),
                            ),
                            TextButton(
                              key: Key('governance-profile-preview-${profile.id}'),
                              onPressed: _busy
                                  ? null
                                  : () => _previewProfile(profile),
                              child: const Text('Preview'),
                            ),
                            TextButton(
                              key: Key('governance-profile-apply-${profile.id}'),
                              onPressed: _busy
                                  ? null
                                  : () => _applyProfile(profile.id,
                                      dryRun: false),
                              child: const Text('Apply'),
                            ),
                            TextButton(
                              key: Key('governance-profile-delete-${profile.id}'),
                              onPressed: _busy
                                  ? null
                                  : () => _deleteProfile(profile),
                              child: Text(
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
            if (preview != null) ...[
              const SizedBox(height: 8),
              Card(
                key: const Key('governance-apply-preview'),
                color: scheme.secondaryContainer,
                child: Padding(
                  padding: const EdgeInsets.all(10),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        'Dry-run preview: ${preview.applied} would apply, '
                        '${preview.skipped} skipped.',
                        style: Theme.of(context).textTheme.labelMedium,
                      ),
                      const SizedBox(height: 6),
                      for (final change in preview.changes.take(15))
                        Padding(
                          padding: const EdgeInsets.only(top: 4),
                          child: Text(
                            '${change.change} [${change.section}] ${change.key} — ${change.detail}',
                            style: Theme.of(context).textTheme.bodySmall,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                      const SizedBox(height: 8),
                      Row(
                        children: [
                          FilledButton(
                            key: const Key('governance-apply-confirm'),
                            onPressed: _busy || _previewProfileId == null
                                ? null
                                : () => _applyProfile(_previewProfileId!,
                                    dryRun: false),
                            child: const Text('Apply for real'),
                          ),
                          const SizedBox(width: 8),
                          TextButton(
                            onPressed: () => setState(() {
                              _preview = null;
                              _previewProfileId = null;
                            }),
                            child: const Text('Dismiss'),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
            ],
            const SizedBox(height: 12),
            Text(
              'Save current state as profile',
              style: Theme.of(context).textTheme.titleSmall,
            ),
            const SizedBox(height: 6),
            TextField(
              key: const Key('governance-profile-name'),
              controller: _nameCtrl,
              enabled: !_busy,
              decoration: const InputDecoration(labelText: 'Profile name'),
            ),
            const SizedBox(height: 6),
            TextField(
              controller: _descCtrl,
              enabled: !_busy,
              decoration:
                  const InputDecoration(labelText: 'Description (optional)'),
            ),
            const SizedBox(height: 6),
            FilledButton(
              key: const Key('governance-save-current'),
              onPressed: _busy ? null : _saveCurrentAsProfile,
              child: const Text('Save current as profile'),
            ),
            const SizedBox(height: 12),
            Text(
              'Import TOML profile',
              style: Theme.of(context).textTheme.titleSmall,
            ),
            const SizedBox(height: 6),
            TextField(
              key: const Key('governance-import-toml'),
              controller: _importTomlCtrl,
              enabled: !_busy,
              maxLines: 5,
              decoration: const InputDecoration(
                labelText: 'TOML document',
                alignLabelWithHint: true,
              ),
            ),
            const SizedBox(height: 6),
            TextField(
              key: const Key('governance-import-name'),
              controller: _importNameCtrl,
              enabled: !_busy,
              decoration: const InputDecoration(labelText: 'Profile name'),
            ),
            const SizedBox(height: 6),
            OutlinedButton(
              key: const Key('governance-import-btn'),
              onPressed: _busy ? null : _importToml,
              child: const Text('Import TOML'),
            ),
          ],
        ),
      ),
    );
  }
}
