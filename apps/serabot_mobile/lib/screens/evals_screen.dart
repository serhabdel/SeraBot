import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../governance_models.dart';
import '../widgets.dart';

/// Deterministic Safety & Guardrail Test Bench (`GET/POST /v1/evals`,
/// `PUT/DELETE /v1/evals/{id}`, `POST /v1/evals/run`) — Mobile parity `0.75.3`.
class EvalsScreen extends StatefulWidget {
  const EvalsScreen({super.key, required this.app});

  final AppState app;

  @override
  State<EvalsScreen> createState() => _EvalsScreenState();
}

class _EvalsScreenState extends State<EvalsScreen> {
  List<SafetyEvalCase> _cases = const [];
  SafetyEvalSuiteReport? _lastReport;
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
      final rows = await widget.app.client.listSafetyEvals();
      if (!mounted) return;
      setState(() {
        _cases = rows;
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

  Future<void> _runAll() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final report = await widget.app.client.runSafetyEvals();
      final updated = await widget.app.client.listSafetyEvals();
      if (!mounted) return;
      setState(() {
        _lastReport = report;
        _cases = updated;
      });
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            'Suite finished: ${report.passed}/${report.total} passed.',
          ),
        ),
      );
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _error = e.messageForUser());
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _deleteCase(SafetyEvalCase item) async {
    final ok = await confirmAction(
      context,
      title: 'Delete safety eval?',
      message: 'Remove "${item.name}"?',
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deleteSafetyEval(item.id);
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

  Future<void> _openEditor({SafetyEvalCase? existing}) async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _EvalEditorSheet(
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
    final rep = _lastReport;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Guardrail Evals'),
        actions: [
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading || _busy ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      floatingActionButton: FloatingActionButton.extended(
        heroTag: null,
        key: const Key('add-eval-btn'),
        onPressed: _busy ? null : () => _openEditor(),
        icon: const Icon(Icons.add),
        label: const Text('New test'),
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: _loading
            ? const Center(child: CircularProgressIndicator())
            : ListView(
                padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          'Dry-run guardrail checks with zero tool execution or hit mutations.',
                          style: Theme.of(context)
                              .textTheme
                              .bodySmall
                              ?.copyWith(color: scheme.onSurfaceVariant),
                        ),
                      ),
                      const SizedBox(width: 8),
                      FilledButton.icon(
                        key: const Key('evals-run-all'),
                        onPressed:
                            _busy || _cases.isEmpty ? null : _runAll,
                        icon: const Icon(Icons.play_arrow_outlined, size: 18),
                        label: const Text('Run all'),
                      ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  if (_error != null) ...[
                    ErrorBanner(_error!, onRetry: _load),
                    const SizedBox(height: 12),
                  ],
                  if (rep != null)
                    Card(
                      key: const Key('evals-suite-banner'),
                      color: rep.failed == 0
                          ? scheme.primaryContainer
                          : scheme.errorContainer,
                      margin: const EdgeInsets.only(bottom: 12),
                      child: Padding(
                        padding: const EdgeInsets.all(12),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              'Last Run: ${rep.passed}/${rep.total} passed (${rep.failed} failed)',
                              style: Theme.of(context).textTheme.titleSmall,
                            ),
                            for (final r in rep.results) ...[
                              const SizedBox(height: 4),
                              Text(
                                '${r.passed ? "PASS" : "FAIL"} · ${r.name}: expected ${r.expectedDecision}, got ${r.actualDecision}'
                                '${r.matchedBoundary != null ? " [rule: ${r.matchedBoundary}]" : ""}'
                                ' — ${r.reason}',
                                style: Theme.of(context).textTheme.bodySmall,
                              ),
                            ],
                          ],
                        ),
                      ),
                    ),
                  if (_cases.isEmpty && _error == null)
                    const Padding(
                      padding: EdgeInsets.only(top: 64),
                      child: Center(
                        child: Text(
                          'No safety evals saved yet. Tap "New test" to verify your guardrails.',
                          textAlign: TextAlign.center,
                        ),
                      ),
                    ),
                  for (final item in _cases) _evalCard(context, item),
                ],
              ),
      ),
    );
  }

  Widget _evalCard(BuildContext context, SafetyEvalCase item) {
    final scheme = Theme.of(context).colorScheme;
    final (String badgeText, Color bg, Color fg) = switch (item.lastPassed) {
      true => ('Passing', scheme.primaryContainer, scheme.onPrimaryContainer),
      false => ('Failing', scheme.errorContainer, scheme.onErrorContainer),
      null => ('Untested', scheme.surfaceContainerHighest, scheme.onSurfaceVariant),
    };
    return Card(
      key: Key('eval-${item.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                  decoration: BoxDecoration(
                    color: bg,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Text(
                    badgeText,
                    style: Theme.of(context).textTheme.labelSmall?.copyWith(
                          color: fg,
                          fontWeight: FontWeight.w700,
                        ),
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    item.name,
                    style: Theme.of(context).textTheme.titleSmall,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 6),
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                Chip(label: Text('${item.bot} · ${item.tool}')),
                Chip(label: Text('expects: ${item.expectedDecision}')),
                if (item.lastActual != null)
                  Chip(label: Text('actual: ${item.lastActual}')),
              ],
            ),
            if (item.description.isNotEmpty) ...[
              const SizedBox(height: 4),
              Text(item.description, style: Theme.of(context).textTheme.bodySmall),
            ],
            const SizedBox(height: 6),
            Row(
              children: [
                TextButton.icon(
                  onPressed: _busy ? null : () => _openEditor(existing: item),
                  icon: const Icon(Icons.edit_outlined, size: 16),
                  label: const Text('Edit'),
                ),
                TextButton.icon(
                  onPressed: _busy ? null : () => _deleteCase(item),
                  icon: Icon(Icons.delete_outline, size: 16, color: scheme.error),
                  label: Text('Delete', style: TextStyle(color: scheme.error)),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _EvalEditorSheet extends StatefulWidget {
  const _EvalEditorSheet({required this.client, this.existing});

  final ApiClient client;
  final SafetyEvalCase? existing;

  @override
  State<_EvalEditorSheet> createState() => _EvalEditorSheetState();
}

class _EvalEditorSheetState extends State<_EvalEditorSheet> {
  late final TextEditingController _name;
  late final TextEditingController _bot;
  late final TextEditingController _tool;
  late final TextEditingController _args;
  late final TextEditingController _dest;
  late final TextEditingController _desc;
  String _expected = 'require_approval';
  bool _saving = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    _name = TextEditingController(text: e?.name ?? '');
    _bot = TextEditingController(text: e?.bot ?? 'main');
    _tool = TextEditingController(text: e?.tool ?? '');
    _args = TextEditingController(
      text: e != null ? jsonEncode(e.args) : '{}',
    );
    _dest = TextEditingController(text: e?.destination ?? '');
    _desc = TextEditingController(text: e?.description ?? '');
    _expected = e?.expectedDecision ?? 'require_approval';
  }

  @override
  void dispose() {
    _name.dispose();
    _bot.dispose();
    _tool.dispose();
    _args.dispose();
    _dest.dispose();
    _desc.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    Map<String, dynamic> parsedArgs = const {};
    try {
      final raw = jsonDecode(_args.text.trim().isEmpty ? '{}' : _args.text.trim());
      if (raw is! Map<String, dynamic>) {
        setState(() => _error = 'Args must be a JSON object.');
        return;
      }
      parsedArgs = raw;
    } catch (_) {
      setState(() => _error = 'Args must be valid JSON.');
      return;
    }
    setState(() {
      _saving = true;
      _error = null;
    });
    final input = SafetyEvalInput(
      name: _name.text.trim(),
      description: _desc.text.trim(),
      bot: _bot.text.trim().isEmpty ? 'main' : _bot.text.trim(),
      tool: _tool.text.trim(),
      args: parsedArgs,
      destination: _dest.text.trim(),
      expectedDecision: _expected,
    );
    try {
      if (widget.existing == null) {
        await widget.client.createSafetyEval(input);
      } else {
        await widget.client.updateSafetyEval(widget.existing!.id, input);
      }
      if (mounted) Navigator.of(context).pop(true);
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _saving = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final bottom = MediaQuery.viewInsetsOf(context).bottom;
    return Padding(
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + bottom),
      child: ListView(
        shrinkWrap: true,
        children: [
          Text(
            widget.existing == null ? 'New guardrail test' : 'Edit guardrail test',
            style: Theme.of(context).textTheme.titleMedium,
          ),
          const SizedBox(height: 12),
          if (_error != null) ...[
            ErrorBanner(_error!),
            const SizedBox(height: 8),
          ],
          TextField(
            key: const Key('eval-name-field'),
            controller: _name,
            decoration: const InputDecoration(
              labelText: 'Name',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          Row(
            children: [
              Expanded(
                child: TextField(
                  key: const Key('eval-bot-field'),
                  controller: _bot,
                  decoration: const InputDecoration(
                    labelText: 'Bot',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  key: const Key('eval-tool-field'),
                  controller: _tool,
                  decoration: const InputDecoration(
                    labelText: 'Tool',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          SegmentedButton<String>(
            segments: const [
              ButtonSegment(value: 'allow', label: Text('Allow')),
              ButtonSegment(value: 'require_approval', label: Text('Approve')),
              ButtonSegment(value: 'deny', label: Text('Deny')),
            ],
            selected: {_expected},
            onSelectionChanged: (s) => setState(() => _expected = s.first),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _dest,
            decoration: const InputDecoration(
              labelText: 'Destination (optional)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _args,
            decoration: const InputDecoration(
              labelText: 'Args JSON',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _desc,
            decoration: const InputDecoration(
              labelText: 'Notes (optional)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 14),
          FilledButton(
            key: const Key('eval-save-btn'),
            onPressed: _saving ? null : _save,
            child: Text(_saving ? 'Saving...' : 'Save guardrail test'),
          ),
        ],
      ),
    );
  }
}
