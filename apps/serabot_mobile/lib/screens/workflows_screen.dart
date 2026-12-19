import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../workflows_models.dart';
import '../widgets.dart';
import 'trace_sheet.dart';

/// Workflows parity with desktop (interactive custom/built-in routines with
/// 3-strike auto-pause banner, Reset & Resume, Run Now, Run History, source
/// health, and active plans).
class WorkflowsScreen extends StatefulWidget {
  const WorkflowsScreen({super.key, required this.app, this.onQuickJump});

  final AppState app;
  final VoidCallback? onQuickJump;

  @override
  State<WorkflowsScreen> createState() => _WorkflowsScreenState();
}

class _WorkflowsScreenState extends State<WorkflowsScreen> {
  bool _loading = true;
  bool _busy = false;
  bool _automationFrozen = false;
  String? _error;
  WorkflowsSnapshot _snapshot = const WorkflowsSnapshot();
  List<PipelineInfo> _pipelines = const [];
  bool _pipelinesSupported = true;
  final Map<String, List<PipelineRunInfo>> _pipelineRuns = {};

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
      final snap = await widget.app.client.workflowsSnapshot();
      var frozen = _automationFrozen;
      try {
        final ov = await widget.app.client.overview();
        if (ov != null) {
          frozen = ov.automationFrozen;
        }
      } catch (_) {
        // Older servers/mocks may not expose /v1/overview.
      }
      // Pipelines (0.75.4); older servers return 404.
      List<PipelineInfo> pipelines = const [];
      var pipelinesSupported = true;
      try {
        pipelines = await widget.app.client.listPipelines();
      } on ApiException catch (e) {
        if (e.statusCode == 404) {
          pipelinesSupported = false;
        } else {
          rethrow;
        }
      }
      if (!mounted) {
        return;
      }
      setState(() {
        _snapshot = snap;
        _automationFrozen = frozen;
        _pipelines = pipelines;
        _pipelinesSupported = pipelinesSupported;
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

  Future<void> _toggleFreeze(bool freeze) async {
    setState(() => _busy = true);
    try {
      final st = freeze
          ? await widget.app.client
              .freezeAutomation(reason: 'Emergency pause from Workflows')
          : await widget.app.client.thawAutomation();
      if (mounted) {
        setState(() => _automationFrozen = st.frozen);
      }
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

  void _openTraces(String conversationId) {
    showConversationTraceSheet(
      context,
      client: widget.app.client,
      conversationId: conversationId,
    );
  }

  /// Run a pipeline and refresh its run history (0.75.4).
  Future<void> _runPipeline(PipelineInfo pipeline, {int? fromStep}) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.runPipeline(pipeline.id, fromStep: fromStep);
      final runs = await widget.app.client.listPipelineRuns(pipeline.id);
      if (mounted) {
        setState(() => _pipelineRuns[pipeline.id] = runs);
      }
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Load run history for a pipeline (0.75.4).
  Future<void> _loadPipelineRuns(PipelineInfo pipeline) async {
    try {
      final runs = await widget.app.client.listPipelineRuns(pipeline.id);
      if (mounted) {
        setState(() => _pipelineRuns[pipeline.id] = runs);
      }
    } on ApiException {
      // History is best-effort; the pipeline list still works without it.
    }
  }

  /// Delete a pipeline after confirmation (0.75.4).
  Future<void> _deletePipeline(PipelineInfo pipeline) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Delete pipeline'),
        content: Text('Delete "${pipeline.name}" and its run history?'),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(context).pop(true),
            child: const Text('Delete'),
          ),
        ],
      ),
    );
    if (confirmed != true) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deletePipeline(pipeline.id);
      if (mounted) {
        setState(() {
          _pipelines = _pipelines.where((p) => p.id != pipeline.id).toList();
          _pipelineRuns.remove(pipeline.id);
        });
      }
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _toggleRoutine(Routine r, bool enabled) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.putRoutine(r.name, {'enabled': enabled});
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

  Future<void> _runNow(Routine r) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.runRoutine(r.name);
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('Queued ${routineDisplayTitle(r)}.')),
        );
      }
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

  Future<void> _deleteRoutine(Routine r) async {
    final ok = await confirmAction(
      context,
      title: 'Delete routine?',
      message: 'Remove "${routineDisplayTitle(r)}" (${r.name})?',
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deleteRoutine(r.name);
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

  Future<void> _openHistory(Routine r) async {
    try {
      final runs = await widget.app.client.listRoutineRuns(r.name);
      if (!mounted) return;
      await showModalBottomSheet<void>(
        context: context,
        showDragHandle: true,
        useSafeArea: true,
        builder: (ctx) => ListView(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 24),
          children: [
            Text(
              '${routineDisplayTitle(r)} — Recent runs',
              style: Theme.of(ctx).textTheme.titleMedium,
            ),
            const SizedBox(height: 10),
            if (runs.isEmpty)
              const Padding(
                padding: EdgeInsets.symmetric(vertical: 24),
                child: Center(child: Text('No recorded runs yet.')),
              ),
            for (final run in runs)
              ListTile(
                dense: true,
                leading: Icon(
                  run.status == 'ok' || run.status == 'completed'
                      ? Icons.check_circle_outline
                      : (run.status == 'failed'
                          ? Icons.error_outline
                          : Icons.schedule),
                ),
                title: Text('${run.status} \u00b7 ${shortTime(run.startedAt)}'),
                subtitle: Text(run.error ?? run.summary ?? ''),
              ),
          ],
        ),
      );
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  Future<void> _openRoutineEditor({Routine? existing}) async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _RoutineEditorSheet(
        app: widget.app,
        existing: existing,
      ),
    );
    if (saved == true) {
      await _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Workflows'),
        actions: [
          if (widget.onQuickJump != null)
            IconButton(
              tooltip: 'Quick Jump',
              onPressed: widget.onQuickJump,
              icon: const Icon(Icons.bolt_rounded),
            ),
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      floatingActionButton: _snapshot.routinesSupported
          ? FloatingActionButton.extended(
              heroTag: null,
              key: const Key('new-routine-btn'),
              onPressed: _busy ? null : () => _openRoutineEditor(),
              icon: const Icon(Icons.add_alarm_outlined),
              label: const Text('New routine'),
            )
          : null,
      body: RefreshIndicator(
        onRefresh: _load,
        child: _body(context),
      ),
    );
  }

  Widget _body(BuildContext context) {
    if (_loading && _error == null) {
      return ListView(
        physics: const AlwaysScrollableScrollPhysics(),
        children: const [
          SizedBox(height: 120),
          Center(child: CircularProgressIndicator()),
        ],
      );
    }
    final children = <Widget>[];
    if (_error != null) {
      children.add(Padding(
        padding: const EdgeInsets.all(16),
        child: ErrorBanner(_error!, onRetry: _load),
      ));
    }
    if (_snapshot.routinesSupported) {
      children.add(
        Padding(
          padding: const EdgeInsets.only(top: 10),
          child: Card(
            key: const Key('workflows-freeze-card'),
            color: _automationFrozen
                ? Theme.of(context).colorScheme.errorContainer
                : null,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
              child: Row(
                children: [
                  Icon(
                    _automationFrozen
                        ? Icons.shield_outlined
                        : Icons.play_circle_outline,
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Text(
                      _automationFrozen
                          ? 'Automation frozen: scheduled routines will not run.'
                          : 'Automation active: scheduled routines running normally.',
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ),
                  const SizedBox(width: 8),
                  FilledButton.tonal(
                    key: const Key('workflows-freeze-btn'),
                    onPressed:
                        _busy ? null : () => _toggleFreeze(!_automationFrozen),
                    child: Text(
                      _automationFrozen ? 'Resume' : 'Freeze All',
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      );
    }
    children.addAll([
      _section(
        context,
        title: 'Scheduled routines',
        unsupported: !_snapshot.routinesSupported,
        unsupportedMessage: 'This server does not expose /v1/routines yet.',
        emptyMessage: 'No routines configured.',
        isEmpty: _snapshot.routines.isEmpty,
        child: _routineList(_snapshot.routines),
      ),
      _section(
        context,
        title: 'Source health',
        unsupported: !_snapshot.sourcesSupported,
        unsupportedMessage: 'This server does not expose /v1/monitoring/sources yet.',
        emptyMessage: 'No watcher sources configured.',
        isEmpty: _snapshot.sources.isEmpty,
        child: _sourceList(_snapshot.sources),
      ),
      _section(
        context,
        title: 'Active plans',
        unsupported: !_snapshot.activeSupported,
        unsupportedMessage: 'This server does not expose /v1/workflows/active yet.',
        emptyMessage: 'No incomplete plans.',
        isEmpty: _snapshot.active.isEmpty,
        child: _activeList(_snapshot.active),
      ),
      _section(
        context,
        title: 'Routine pipelines',
        unsupported: !_pipelinesSupported,
        unsupportedMessage: 'This server does not expose /v1/pipelines yet.',
        emptyMessage: 'No pipelines configured.',
        isEmpty: _pipelines.isEmpty,
        child: _pipelineList(_pipelines),
      ),
      const SizedBox(height: 80),
    ]);
    return ListView(
      physics: const AlwaysScrollableScrollPhysics(),
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      children: children,
    );
  }

  Widget _section(
    BuildContext context, {
    required String title,
    required bool unsupported,
    required String unsupportedMessage,
    required String emptyMessage,
    required bool isEmpty,
    required Widget child,
  }) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 12),
        Text(title, style: Theme.of(context).textTheme.titleMedium),
        const SizedBox(height: 8),
        if (unsupported)
          Text(unsupportedMessage,
              style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ))
        else if (isEmpty)
          Text(emptyMessage,
              style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ))
        else
          child,
      ],
    );
  }

  Widget _routineList(List<Routine> routines) {
    return Column(
      children: [
        for (final r in routines)
          _RoutineTile(
            routine: r,
            busy: _busy,
            onToggle: (v) => _toggleRoutine(r, v),
            onRunNow: () => _runNow(r),
            onHistory: () => _openHistory(r),
            onEdit: () => _openRoutineEditor(existing: r),
            onDelete: r.isCustom ? () => _deleteRoutine(r) : null,
          ),
      ],
    );
  }

  Widget _sourceList(List<MonitoringSource> sources) {
    return Column(
      children: [
        for (final s in sources) _SourceTile(source: s),
      ],
    );
  }

  String? _conversationName(String id) {
    for (final c in widget.app.conversations) {
      if (c.id == id) {
        return c.displayTitle;
      }
    }
    return null;
  }

  Widget _activeList(List<ActiveWorkflow> plans) {
    return Column(
      children: [
        for (final p in plans)
          _ActiveTile(
            plan: p,
            conversation: _conversationName(p.conversationId),
            onTraces: () => _openTraces(p.conversationId),
          ),
      ],
    );
  }

  Widget _pipelineList(List<PipelineInfo> pipelines) {
    return Column(
      children: [
        for (final p in pipelines)
          _PipelineTile(
            key: Key('pipeline-${p.id}'),
            pipeline: p,
            runs: _pipelineRuns[p.id] ?? const [],
            busy: _busy,
            onRun: () => _runPipeline(p),
            onRerunFrom: (step) => _runPipeline(p, fromStep: step),
            onDelete: () => _deletePipeline(p),
            onExpand: () => _loadPipelineRuns(p),
          ),
      ],
    );
  }
}

/// Status pill for pipeline runs and steps (0.75.4).
class _PipelineStatusPill extends StatelessWidget {
  const _PipelineStatusPill({required this.status});

  final String status;

  @override
  Widget build(BuildContext context) {
    final (icon, label, color) = switch (status) {
      'ok' || 'completed' => (
          Icons.check_circle_outline,
          'Completed',
          Theme.of(context).colorScheme.primary,
        ),
      'failed' => (
          Icons.error_outline,
          'Failed',
          Theme.of(context).colorScheme.error,
        ),
      'running' => (
          Icons.sync,
          'Running',
          Theme.of(context).colorScheme.tertiary,
        ),
      _ => (
          Icons.schedule,
          'Pending',
          Theme.of(context).colorScheme.onSurfaceVariant,
        ),
    };
    return Chip(
      avatar: Icon(icon, size: 14, color: color),
      label: Text(label, style: Theme.of(context).textTheme.labelSmall),
      visualDensity: VisualDensity.compact,
      side: BorderSide.none,
    );
  }
}

/// One pipeline card with step timeline and run history (0.75.4).
class _PipelineTile extends StatefulWidget {
  const _PipelineTile({
    super.key,
    required this.pipeline,
    required this.runs,
    required this.busy,
    required this.onRun,
    required this.onRerunFrom,
    required this.onDelete,
    required this.onExpand,
  });

  final PipelineInfo pipeline;
  final List<PipelineRunInfo> runs;
  final bool busy;
  final VoidCallback onRun;
  final ValueChanged<int> onRerunFrom;
  final VoidCallback onDelete;
  final VoidCallback onExpand;

  @override
  State<_PipelineTile> createState() => _PipelineTileState();
}

class _PipelineTileState extends State<_PipelineTile> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) {
    final pipeline = widget.pipeline;
    final latestRun = widget.runs.isNotEmpty ? widget.runs.first : null;
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        'Pipeline · ${pipeline.steps.length} steps',
                        style: Theme.of(context).textTheme.labelSmall,
                      ),
                      Text(
                        pipeline.name,
                        style: Theme.of(context).textTheme.titleSmall,
                      ),
                      if (pipeline.description.isNotEmpty)
                        Text(
                          pipeline.description,
                          style: Theme.of(context).textTheme.bodySmall,
                        ),
                    ],
                  ),
                ),
                if (latestRun != null)
                  _PipelineStatusPill(status: latestRun.status),
              ],
            ),
            const SizedBox(height: 8),
            // Step timeline pills.
            for (var i = 0; i < pipeline.steps.length; i++)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 2),
                child: Row(
                  children: [
                    CircleAvatar(
                      radius: 10,
                      child: Text(
                        '${i + 1}',
                        style: Theme.of(context).textTheme.labelSmall,
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            pipeline.steps[i].kind,
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                          if (pipeline.steps[i].summary.isNotEmpty)
                            Text(
                              pipeline.steps[i].summary,
                              style: Theme.of(context).textTheme.labelSmall,
                              overflow: TextOverflow.ellipsis,
                            ),
                        ],
                      ),
                    ),
                    _PipelineStatusPill(
                      status: latestRun != null && i < latestRun.steps.length
                          ? latestRun.steps[i].status
                          : 'pending',
                    ),
                  ],
                ),
              ),
            const SizedBox(height: 8),
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                TextButton.icon(
                  onPressed: widget.busy || !pipeline.enabled ? null : widget.onRun,
                  icon: const Icon(Icons.play_arrow, size: 16),
                  label: const Text('Run'),
                ),
                TextButton.icon(
                  onPressed: () {
                    setState(() => _expanded = !_expanded);
                    if (_expanded) widget.onExpand();
                  },
                  icon: Icon(
                    _expanded ? Icons.expand_less : Icons.expand_more,
                    size: 16,
                  ),
                  label: Text(_expanded ? 'Hide' : 'Logs'),
                ),
                TextButton.icon(
                  onPressed: widget.busy ? null : widget.onDelete,
                  icon: const Icon(Icons.delete_outline, size: 16),
                  label: const Text('Delete'),
                ),
              ],
            ),
            if (_expanded && latestRun != null) ...[
              const Divider(),
              for (final step in latestRun.steps)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 4),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          Expanded(
                            child: Text(
                              'Step ${step.index + 1} · ${step.kind}',
                              style: Theme.of(context).textTheme.bodySmall,
                            ),
                          ),
                          _PipelineStatusPill(status: step.status),
                        ],
                      ),
                      if (step.outputPreview != null)
                        Text(
                          step.outputPreview!,
                          style: Theme.of(context).textTheme.labelSmall,
                          maxLines: 3,
                          overflow: TextOverflow.ellipsis,
                        ),
                      if (step.error != null)
                        Text(
                          step.error!,
                          style: Theme.of(context).textTheme.labelSmall?.copyWith(
                                color: Theme.of(context).colorScheme.error,
                              ),
                        ),
                    ],
                  ),
                ),
              if (latestRun.status == 'failed' &&
                  latestRun.currentStep < pipeline.steps.length)
                Align(
                  alignment: Alignment.centerRight,
                  child: FilledButton.tonalIcon(
                    onPressed: widget.busy
                        ? null
                        : () => widget.onRerunFrom(latestRun.currentStep),
                    icon: const Icon(Icons.replay, size: 16),
                    label: Text('Re-run from step ${latestRun.currentStep + 1}'),
                  ),
                ),
            ] else if (_expanded)
              Padding(
                padding: const EdgeInsets.only(top: 8),
                child: Text(
                  'No runs yet.',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _RoutineTile extends StatelessWidget {
  const _RoutineTile({
    required this.routine,
    required this.busy,
    required this.onToggle,
    required this.onRunNow,
    required this.onHistory,
    required this.onEdit,
    this.onDelete,
  });

  final Routine routine;
  final bool busy;
  final ValueChanged<bool> onToggle;
  final VoidCallback onRunNow;
  final VoidCallback onHistory;
  final VoidCallback onEdit;
  final VoidCallback? onDelete;

  @override
  Widget build(BuildContext context) {
    final schedule = formatRoutineSchedule(routine);
    final scheme = Theme.of(context).colorScheme;
    final title = routineDisplayTitle(routine);
    return Card(
      key: Key('routine-${routine.name}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: Theme.of(context).textTheme.titleSmall,
                      ),
                      Text(
                        'Next ${relativeTime(routine.nextRunAt)} \u00b7 $schedule'
                        '${routine.lastRunFor != null ? ' \u00b7 Last ${routine.lastRunFor}' : ''}',
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                _StatusPill(
                  label: routine.enabled ? 'On' : 'Off',
                  color: routine.enabled ? scheme.primary : scheme.outline,
                ),
              ],
            ),
            if (routine.isAutoPaused) ...[
              const SizedBox(height: 8),
              Container(
                key: Key('routine-paused-banner-${routine.name}'),
                padding: const EdgeInsets.all(10),
                decoration: BoxDecoration(
                  color: scheme.errorContainer.withValues(alpha: 0.45),
                  borderRadius: BorderRadius.circular(10),
                  border: Border.all(
                    color: scheme.error.withValues(alpha: 0.4),
                  ),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Icon(
                          Icons.warning_amber_rounded,
                          size: 16,
                          color: scheme.error,
                        ),
                        const SizedBox(width: 6),
                        Expanded(
                          child: Text(
                            'Paused (${routine.consecutiveFailures} failures): ${routine.pausedReason}',
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: 6),
                    FilledButton.tonal(
                      key: Key('routine-reset-${routine.name}'),
                      onPressed: busy ? null : () => onToggle(true),
                      child: const Text('Reset & Resume'),
                    ),
                  ],
                ),
              ),
            ],
            if (routine.prompt != null && routine.prompt!.isNotEmpty) ...[
              const SizedBox(height: 6),
              Text(
                routine.prompt!,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: Theme.of(context)
                    .textTheme
                    .bodySmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              ),
            ],
            const SizedBox(height: 6),
            Wrap(
              spacing: 4,
              children: [
                TextButton.icon(
                  onPressed: busy ? null : onRunNow,
                  icon: const Icon(Icons.play_arrow_outlined, size: 16),
                  label: const Text('Run Now'),
                ),
                TextButton.icon(
                  onPressed: busy ? null : () => onToggle(!routine.enabled),
                  icon: Icon(
                    routine.enabled ? Icons.pause_outlined : Icons.play_circle_outline,
                    size: 16,
                  ),
                  label: Text(routine.enabled ? 'Pause' : 'Resume'),
                ),
                TextButton.icon(
                  key: Key('routine-history-${routine.name}'),
                  onPressed: busy ? null : onHistory,
                  icon: const Icon(Icons.history, size: 16),
                  label: const Text('History'),
                ),
                TextButton.icon(
                  onPressed: busy ? null : onEdit,
                  icon: const Icon(Icons.edit_outlined, size: 16),
                  label: const Text('Edit'),
                ),
                if (onDelete != null)
                  TextButton.icon(
                    onPressed: busy ? null : onDelete,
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
    );
  }
}

class _RoutineEditorSheet extends StatefulWidget {
  const _RoutineEditorSheet({required this.app, this.existing});

  final AppState app;
  final Routine? existing;

  @override
  State<_RoutineEditorSheet> createState() => _RoutineEditorSheetState();
}

class _RoutineEditorSheetState extends State<_RoutineEditorSheet> {
  static const _weekDays = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

  late final TextEditingController _slug;
  late final TextEditingController _label;
  late final TextEditingController _prompt;
  late final TextEditingController _time;
  late final TextEditingController _tz;
  late final TextEditingController _interval;
  String _kind = 'daily';
  String _bot = 'main';
  List<String> _days = ['mon'];
  bool _enabled = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    final rawSlug = e == null
        ? ''
        : (e.name.startsWith('custom_')
            ? e.name.substring('custom_'.length)
            : e.name);
    _slug = TextEditingController(text: rawSlug);
    _label = TextEditingController(text: e?.label ?? '');
    _prompt = TextEditingController(text: e?.prompt ?? '');
    _time = TextEditingController(text: e?.time ?? '09:00');
    _tz = TextEditingController(text: e?.timezone ?? 'UTC');
    _interval = TextEditingController(
      text: '${e?.intervalMinutes ?? 60}',
    );
    _kind = e?.kind ?? 'daily';
    _bot = e?.bot ?? 'main';
    _days = e != null && e.days.isNotEmpty ? List.of(e.days) : ['mon'];
    _enabled = e?.enabled ?? true;
  }

  @override
  void dispose() {
    _slug.dispose();
    _label.dispose();
    _prompt.dispose();
    _time.dispose();
    _tz.dispose();
    _interval.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    final existing = widget.existing;
    final String routineName;
    if (existing != null) {
      routineName = existing.name;
    } else {
      final clean = _slug.text.trim().toLowerCase().replaceAll(RegExp(r'[^a-z0-9_-]'), '_');
      if (clean.isEmpty) {
        setState(() {
          _error = 'Enter a short routine name slug.';
          _busy = false;
        });
        return;
      }
      routineName = clean.startsWith('custom_') ? clean : 'custom_$clean';
    }

    final body = <String, dynamic>{
      'enabled': _enabled,
      'kind': _kind,
      'timezone': _tz.text.trim().isEmpty ? 'UTC' : _tz.text.trim(),
      if (_kind != 'interval')
        'time': _time.text.trim().isEmpty ? '09:00' : _time.text.trim(),
      if (_kind == 'weekly') 'days': _days,
      if (_kind == 'interval')
        'interval_minutes': int.tryParse(_interval.text.trim()) ?? 60,
      if (routineName.startsWith('custom_')) ...{
        if (_label.text.trim().isNotEmpty) 'label': _label.text.trim(),
        'prompt': _prompt.text.trim(),
        'bot': _bot,
      },
    };
    try {
      await widget.app.client.putRoutine(routineName, body);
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
    final bots = widget.app.bots.where((b) => b.enabled).map((b) => b.id).toList();
    if (!bots.contains(_bot)) {
      bots.insert(0, _bot);
    }
    final isCustom = widget.existing == null || widget.existing!.isCustom;
    return Padding(
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + inset),
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              widget.existing == null
                  ? 'New custom routine'
                  : 'Edit ${routineDisplayTitle(widget.existing!)}',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 10),
            if (_error != null) ...[
              ErrorBanner(_error!),
              const SizedBox(height: 8),
            ],
            if (widget.existing == null)
              TextField(
                key: const Key('routine-slug-input'),
                controller: _slug,
                decoration: const InputDecoration(
                  labelText: 'Slug (saved as custom_<slug>)',
                ),
              ),
            if (isCustom) ...[
              const SizedBox(height: 8),
              TextField(
                key: const Key('routine-label-input'),
                controller: _label,
                decoration: const InputDecoration(labelText: 'Title'),
              ),
              const SizedBox(height: 8),
              TextField(
                key: const Key('routine-prompt-input'),
                controller: _prompt,
                minLines: 2,
                maxLines: 5,
                decoration: const InputDecoration(
                  labelText: 'Prompt to run',
                  alignLabelWithHint: true,
                ),
              ),
              const SizedBox(height: 8),
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: [
                  for (final b in bots.take(8))
                    ChoiceChip(
                      label: Text(b),
                      selected: _bot == b,
                      onSelected: (_) => setState(() => _bot = b),
                    ),
                ],
              ),
            ],
            const SizedBox(height: 10),
            SegmentedButton<String>(
              segments: const [
                ButtonSegment(value: 'daily', label: Text('Daily')),
                ButtonSegment(value: 'weekdays', label: Text('Weekdays')),
                ButtonSegment(value: 'weekly', label: Text('Weekly')),
                ButtonSegment(value: 'interval', label: Text('Interval')),
              ],
              selected: {_kind},
              onSelectionChanged: (s) => setState(() => _kind = s.first),
            ),
            const SizedBox(height: 8),
            if (_kind == 'weekly')
              Wrap(
                spacing: 6,
                children: [
                  for (final d in _weekDays)
                    FilterChip(
                      label: Text(d),
                      selected: _days.contains(d),
                      onSelected: (on) {
                        setState(() {
                          if (on) {
                            if (!_days.contains(d)) _days = [..._days, d];
                          } else if (_days.length > 1) {
                            _days = _days.where((x) => x != d).toList();
                          }
                        });
                      },
                    ),
                ],
              ),
            if (_kind == 'interval')
              TextField(
                controller: _interval,
                keyboardType: TextInputType.number,
                decoration: const InputDecoration(labelText: 'Interval (minutes)'),
              )
            else
              Row(
                children: [
                  Expanded(
                    child: TextField(
                      controller: _time,
                      decoration: const InputDecoration(labelText: 'Time (HH:MM)'),
                    ),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: TextField(
                      controller: _tz,
                      decoration: const InputDecoration(labelText: 'Timezone'),
                    ),
                  ),
                ],
              ),
            const SizedBox(height: 12),
            Row(
              children: [
                const Spacer(),
                TextButton(
                  onPressed: _busy ? null : () => Navigator.of(context).pop(false),
                  child: const Text('Cancel'),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  key: const Key('routine-save-btn'),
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

class _SourceTile extends StatelessWidget {
  const _SourceTile({required this.source});
  final MonitoringSource source;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final run = source.lastRun;
    final at = run?.finishedAt ?? run?.startedAt;
    final when = at == null ? null : relativeTime(at);
    final url = source.url;
    final host = url == null ? null : (sourceHost(url) ?? url);
    final status = switch (run?.ok) {
      true => run!.notModified
          ? 'OK \u00b7 Unchanged (304)${when == null ? '' : ' \u00b7 $when'}'
          : 'OK \u00b7 ${run.itemsSeen.clamp(0, 1 << 30)} items'
              '${when == null ? '' : ' \u00b7 $when'}',
      false => run?.error ?? 'Error',
      null => 'No run yet',
    };
    return Card(
      margin: const EdgeInsets.only(bottom: 8),
      child: ListTile(
        title: Text(source.name, maxLines: 1, overflow: TextOverflow.ellipsis),
        subtitle: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    host ?? 'URL unavailable',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: host == null
                        ? TextStyle(
                            fontStyle: FontStyle.italic,
                            color: scheme.onSurfaceVariant,
                          )
                        : null,
                  ),
                ),
                if (url != null)
                  IconButton(
                    key: const Key('copy-source-url'),
                    tooltip: 'Copy feed URL',
                    visualDensity: VisualDensity.compact,
                    icon: const Icon(Icons.copy, size: 18),
                    onPressed: () async {
                      final messenger = ScaffoldMessenger.of(context);
                      await Clipboard.setData(ClipboardData(text: url));
                      messenger.showSnackBar(
                        const SnackBar(content: Text('Feed URL copied')),
                      );
                    },
                  ),
              ],
            ),
            Text('${source.kind}\n$status'),
          ],
        ),
        isThreeLine: true,
        trailing: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (run != null && run.ok && run.notModified) ...[
              KeyedSubtree(
                key: Key('source-304-${source.name}'),
                child: _StatusPill(
                  label: 'Unchanged (304)',
                  color: scheme.secondary,
                ),
              ),
              const SizedBox(width: 6),
            ],
            _StatusPill(
              label: source.enabled ? 'Enabled' : 'Disabled',
              color: source.enabled ? scheme.primary : scheme.outline,
            ),
          ],
        ),
      ),
    );
  }
}

class _ActiveTile extends StatelessWidget {
  const _ActiveTile({
    required this.plan,
    required this.onTraces,
    this.conversation,
  });

  final ActiveWorkflow plan;
  final String? conversation;
  final VoidCallback onTraces;

  @override
  Widget build(BuildContext context) {
    return Card(
      margin: const EdgeInsets.only(bottom: 8),
      child: ListTile(
        title: Text(plan.goal, maxLines: 2, overflow: TextOverflow.ellipsis),
        subtitle: Text(
          '${planConversationLabel(conversation, plan.conversationId)}\n'
          '${planProgress(plan.done, plan.total)}'
          '${plan.updatedAt != null ? ' \u00b7 Updated ${relativeTime(plan.updatedAt!)}' : ''}',
        ),
        isThreeLine: true,
        trailing: IconButton(
          tooltip: 'Tool trace',
          onPressed: onTraces,
          icon: const Icon(Icons.timeline_outlined),
        ),
      ),
    );
  }
}

class _StatusPill extends StatelessWidget {
  const _StatusPill({required this.label, required this.color});
  final String label;
  final Color color;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
      decoration: BoxDecoration(
        border: Border.all(color: color),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Text(label, style: TextStyle(fontSize: 12, color: color)),
    );
  }
}
