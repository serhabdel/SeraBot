// Wave C5 / A4: read-only Workflows + traces parsing (mirrors serabot-desktop workflows.rs).

const _maxName = 120;
const _maxTime = 64;
const _maxGoal = 500;
const _maxError = 300;
const _maxUrl = 512;
const _maxKind = 64;
const _maxConversation = 128;
const _maxRoutines = 64;
const _maxSources = 200;
const _maxActive = 200;
const _maxTraces = 500;
const _maxTool = 128;
const _maxEvent = 64;
const _maxHash = 128;
const _maxDest = 512;

bool _isControl(int r) => r <= 0x1f || (r >= 0x7f && r <= 0x9f);

String? _clean(dynamic value, String key, int max) {
  if (value is! Map<String, dynamic>) {
    return null;
  }
  final raw = value[key];
  if (raw is! String) {
    return null;
  }
  final text = raw.runes
      .where((r) => !_isControl(r))
      .take(max)
      .map(String.fromCharCode)
      .join()
      .trim();
  return text.isEmpty ? null : text;
}

String? _optStr(Map<String, dynamic> value, String key, int max) {
  final v = value[key];
  if (v == null) {
    return null;
  }
  return _clean(value, key, max);
}

String _cleanOrEmpty(Map<String, dynamic> value, String key, int max) {
  return _clean(value, key, max) ?? '';
}

class Routine {
  const Routine({
    required this.name,
    required this.enabled,
    required this.nextRunAt,
    this.kind = 'daily',
    this.lastRunFor,
    this.time,
    this.timezone,
    this.label,
    this.prompt,
    this.bot,
    this.days = const [],
    this.intervalMinutes,
    this.consecutiveFailures = 0,
    this.pausedReason,
  });

  final String name;
  final String kind;
  final bool enabled;
  final String nextRunAt;
  final String? lastRunFor;
  final String? time;
  final String? timezone;
  final String? label;
  final String? prompt;
  final String? bot;
  final List<String> days;
  final int? intervalMinutes;
  final int consecutiveFailures;
  final String? pausedReason;

  bool get isCustom => name.startsWith('custom_');

  bool get isAutoPaused =>
      pausedReason != null && pausedReason!.trim().isNotEmpty;

  static Routine? fromJson(Map<String, dynamic> row) {
    final name = _clean(row, 'name', _maxName);
    final enabled = row['enabled'];
    if (name == null || enabled is! bool) {
      return null;
    }
    final config = row['config'];
    final cfg =
        config is Map<String, dynamic> ? config : const <String, dynamic>{};
    String? cfgStr(String key, int max) {
      final raw = cfg[key];
      if (raw is! String) return null;
      final cleaned = raw.runes
          .where((r) => !_isControl(r))
          .take(max)
          .map(String.fromCharCode)
          .join()
          .trim();
      return cleaned.isEmpty ? null : cleaned;
    }

    String? prompt;
    final pRaw = cfg['prompt'];
    if (pRaw is String && pRaw.trim().isNotEmpty) {
      prompt = pRaw.runes.take(2000).map(String.fromCharCode).join().trim();
    }

    final daysRaw = cfg['days'];
    final days = daysRaw is List
        ? daysRaw
            .whereType<String>()
            .map((d) => d.trim())
            .where((d) => d.isNotEmpty)
            .take(7)
            .toList()
        : const <String>[];

    final intervalRaw = cfg['interval_minutes'];
    final intervalMinutes =
        intervalRaw is int ? intervalRaw : (intervalRaw is num ? intervalRaw.toInt() : null);

    final failuresRaw = row['consecutive_failures'];
    final consecutiveFailures = failuresRaw is int
        ? failuresRaw
        : (failuresRaw is num ? failuresRaw.toInt() : 0);

    return Routine(
      name: name,
      kind: _clean(row, 'kind', _maxKind) ?? 'daily',
      enabled: enabled,
      nextRunAt: _cleanOrEmpty(row, 'next_run_at', _maxTime),
      lastRunFor: _optStr(row, 'last_run_for', _maxTime),
      time: cfgStr('time', 16),
      timezone: cfgStr('timezone', 64) ?? cfgStr('tz', 64),
      label: cfgStr('label', 240),
      prompt: prompt,
      bot: cfgStr('bot', 64),
      days: days,
      intervalMinutes: intervalMinutes,
      consecutiveFailures: consecutiveFailures,
      pausedReason: _optStr(row, 'paused_reason', _maxError),
    );
  }
}

String routineDisplayTitle(Routine r) {
  final l = r.label?.trim();
  if (l != null && l.isNotEmpty) {
    return l;
  }
  switch (r.name) {
    case 'morning_brief':
      return 'Morning Brief';
    default:
      final raw = r.name.startsWith('custom_')
          ? r.name.substring('custom_'.length)
          : r.name;
      return raw
          .split('_')
          .where((s) => s.isNotEmpty)
          .map((s) => s[0].toUpperCase() + s.substring(1))
          .join(' ');
  }
}

String formatRoutineSchedule(Routine r) {
  final tz = r.timezone ?? 'UTC';
  switch (r.kind) {
    case 'interval':
      final mins = r.intervalMinutes ?? 60;
      if (mins >= 60 && mins % 60 == 0) {
        final hrs = mins ~/ 60;
        return hrs == 1 ? 'Every hour' : 'Every $hrs hours';
      }
      return 'Every $mins min';
    case 'weekdays':
      return 'Weekdays at ${r.time ?? '09:00'} ($tz)';
    case 'weekly':
      final dayText = r.days.isEmpty ? 'Weekly' : r.days.join(', ');
      return '$dayText at ${r.time ?? '09:00'} ($tz)';
    default:
      return '${r.time ?? '\u2014'} ($tz)';
  }
}

class RoutineRun {
  const RoutineRun({
    required this.id,
    required this.routineName,
    required this.status,
    this.summary,
    this.error,
    required this.startedAt,
    this.finishedAt,
  });

  factory RoutineRun.fromJson(Map<String, dynamic> row) {
    return RoutineRun(
      id: _cleanOrEmpty(row, 'id', _maxHash),
      routineName: _cleanOrEmpty(row, 'routine_name', _maxName),
      status: _cleanOrEmpty(row, 'status', _maxKind),
      summary: _optStr(row, 'summary', _maxGoal),
      error: _optStr(row, 'error', _maxError),
      startedAt: _cleanOrEmpty(row, 'started_at', _maxTime),
      finishedAt: _optStr(row, 'finished_at', _maxTime),
    );
  }

  final String id;
  final String routineName;
  final String status;
  final String? summary;
  final String? error;
  final String startedAt;
  final String? finishedAt;
}

List<RoutineRun> parseRoutineRuns(Map<String, dynamic> value) {
  final raw = value['runs'] as List<dynamic>? ?? const [];
  return raw.whereType<Map<String, dynamic>>().map(RoutineRun.fromJson).toList();
}

class SourceLastRun {
  const SourceLastRun({
    required this.ok,
    this.error,
    required this.itemsSeen,
    this.startedAt,
    this.finishedAt,
    this.notModified = false,
  });

  final bool ok;
  final String? error;
  final int itemsSeen;
  final String? startedAt;
  final String? finishedAt;
  final bool notModified;

  static SourceLastRun? fromJson(Map<String, dynamic> row) {
    final ok = row['ok'];
    if (ok is! bool) {
      return null;
    }
    final items = row['items_seen'];
    return SourceLastRun(
      ok: ok,
      error: _optStr(row, 'error', _maxError),
      itemsSeen: items is int ? items : (items is num ? items.toInt() : 0),
      startedAt: _optStr(row, 'started_at', _maxTime),
      finishedAt: _optStr(row, 'finished_at', _maxTime),
      notModified: row['not_modified'] as bool? ?? false,
    );
  }
}

class MonitoringSource {
  const MonitoringSource({
    required this.name,
    required this.kind,
    required this.enabled,
    this.url,
    this.lastRun,
  });

  final String name;
  final String kind;
  final bool enabled;
  final String? url;
  final SourceLastRun? lastRun;

  static MonitoringSource? fromJson(Map<String, dynamic> row) {
    final name = _clean(row, 'name', _maxName);
    if (name == null) {
      return null;
    }
    final kind = _clean(row, 'kind', _maxKind) ?? 'unknown';
    final enabled = row['enabled'] is bool ? row['enabled'] as bool : true;
    final lastRaw = row['last_run'];
    final lastRun = lastRaw is Map<String, dynamic>
        ? SourceLastRun.fromJson(lastRaw)
        : null;
    return MonitoringSource(
      name: name,
      kind: kind,
      enabled: enabled,
      url: _optStr(row, 'url', _maxUrl),
      lastRun: lastRun,
    );
  }
}

class ActiveWorkflow {
  const ActiveWorkflow({
    required this.conversationId,
    required this.goal,
    required this.done,
    required this.total,
    this.updatedAt,
  });

  final String conversationId;
  final String goal;
  final int done;
  final int total;
  final String? updatedAt;

  static ActiveWorkflow? fromJson(Map<String, dynamic> row) {
    final conversationId = _clean(row, 'conversation_id', _maxConversation);
    if (conversationId == null) {
      return null;
    }
    final doneRaw = row['done'];
    final totalRaw = row['total'];
    final done = doneRaw is int
        ? doneRaw
        : (doneRaw is num ? doneRaw.toInt() : 0);
    final total = totalRaw is int
        ? totalRaw
        : (totalRaw is num ? totalRaw.toInt() : 0);
    return ActiveWorkflow(
      conversationId: conversationId,
      goal: _clean(row, 'goal', _maxGoal) ?? '(no goal)',
      done: done,
      total: total,
      updatedAt: _optStr(row, 'updated_at', _maxTime),
    );
  }
}

class WorkflowsSnapshot {
  const WorkflowsSnapshot({
    this.routines = const [],
    this.sources = const [],
    this.active = const [],
    this.routinesSupported = false,
    this.sourcesSupported = false,
    this.activeSupported = false,
  });

  final List<Routine> routines;
  final List<MonitoringSource> sources;
  final List<ActiveWorkflow> active;
  final bool routinesSupported;
  final bool sourcesSupported;
  final bool activeSupported;
}

List<Routine>? parseRoutines(Map<String, dynamic> value) {
  final rows = value['routines'];
  if (rows is! List || rows.length > _maxRoutines) {
    return null;
  }
  final out = <Routine>[];
  for (final row in rows) {
    if (row is! Map<String, dynamic>) {
      return null;
    }
    final r = Routine.fromJson(row);
    if (r == null) {
      continue;
    }
    out.add(r);
  }
  return out;
}

List<MonitoringSource>? parseSources(Map<String, dynamic> value) {
  final rows = value['sources'];
  if (rows is! List || rows.length > _maxSources) {
    return null;
  }
  final out = <MonitoringSource>[];
  for (final row in rows) {
    if (row is! Map<String, dynamic>) {
      return null;
    }
    final s = MonitoringSource.fromJson(row);
    if (s == null) {
      continue;
    }
    out.add(s);
  }
  return out;
}

List<ActiveWorkflow>? parseActiveWorkflows(Map<String, dynamic> value) {
  final rows = value['workflows'];
  if (rows is! List || rows.length > _maxActive) {
    return null;
  }
  final out = <ActiveWorkflow>[];
  for (final row in rows) {
    if (row is! Map<String, dynamic>) {
      return null;
    }
    final w = ActiveWorkflow.fromJson(row);
    if (w == null) {
      continue;
    }
    out.add(w);
  }
  return out;
}

String formatNextRun(String raw) {
  final flat = raw.runes
      .where((r) => !_isControl(r))
      .take(_maxTime)
      .map(String.fromCharCode)
      .join()
      .trim();
  return flat.isEmpty ? '\u2014' : flat;
}

/// "5m ago" or "in 2h" for an RFC 3339 stamp. A stamp that cannot be read is
/// shown trimmed as-is, so nothing is hidden. [now] is for tests.
String relativeTime(String raw, {DateTime? now}) {
  final at = DateTime.tryParse(raw.trim());
  if (at == null) {
    return formatNextRun(raw);
  }
  final diff = at.difference(now ?? DateTime.now()).inSeconds;
  if (diff.abs() < 45) {
    return 'just now';
  }
  final secs = diff.abs();
  final String span;
  if (secs < 3600) {
    span = '${((secs + 30) ~/ 60).clamp(1, 59)}m';
  } else if (secs < 86400) {
    span = '${secs ~/ 3600}h';
  } else {
    span = '${secs ~/ 86400}d';
  }
  return diff < 0 ? '$span ago' : 'in $span';
}

/// The host of a feed URL for a short subtitle; null when it is not a URL.
String? sourceHost(String url) {
  final uri = Uri.tryParse(url.trim());
  final host = uri?.host ?? '';
  return host.isEmpty ? null : host;
}

/// A conversation id cut short for display, ending in an ellipsis.
String shortId(String id, {int max = 14}) {
  final runes = id.runes.toList();
  if (runes.length <= max) {
    return id;
  }
  return '${String.fromCharCodes(runes.take(max - 1))}\u2026';
}

/// The label of an active plan's conversation: its name when known, else a
/// shortened id.
String planConversationLabel(String? name, String id) {
  final n = name?.trim() ?? '';
  return n.isEmpty ? shortId(id) : n;
}

String planProgress(int done, int total) {
  if (total == 0) {
    return '0 steps';
  }
  return '$done/$total';
}

class ConversationTrace {
  const ConversationTrace({
    required this.id,
    required this.at,
    required this.event,
    this.tool,
    this.approvalId,
    this.actionId,
    this.canonicalHash,
    this.destination,
    this.elapsedMs,
    this.artifactHash,
  });

  final int id;
  final String at;
  final String event;
  final String? tool;
  final String? approvalId;
  final String? actionId;
  final String? canonicalHash;
  final String? destination;
  final int? elapsedMs;
  final String? artifactHash;

  static ConversationTrace? fromJson(Map<String, dynamic> row) {
    final id = row['id'];
    if (id is! num) {
      return null;
    }
    final event = _clean(row, 'event', _maxEvent);
    final at = _clean(row, 'at', _maxTime);
    if (event == null || at == null) {
      return null;
    }
    final elapsed = row['elapsed_ms'];
    int? elapsedMs;
    if (elapsed is int) {
      elapsedMs = elapsed;
    } else if (elapsed is num) {
      elapsedMs = elapsed.toInt();
    }
    return ConversationTrace(
      id: id.toInt(),
      at: at,
      event: event,
      tool: _optStr(row, 'tool', _maxTool),
      approvalId: _optStr(row, 'approval_id', _maxHash),
      actionId: _optStr(row, 'action_id', _maxHash),
      canonicalHash: _optStr(row, 'canonical_hash', _maxHash),
      destination: _optStr(row, 'destination', _maxDest),
      elapsedMs: elapsedMs,
      artifactHash: _optStr(row, 'artifact_hash', _maxHash),
    );
  }
}

ConversationTracePage parseTraces(Map<String, dynamic> value) {
  final conversationId = _clean(value, 'conversation_id', _maxConversation) ?? '';
  final rows = value['traces'];
  if (rows is! List || rows.length > _maxTraces) {
    throw const FormatException('invalid traces');
  }
  final traces = <ConversationTrace>[];
  for (final row in rows) {
    if (row is! Map<String, dynamic>) {
      throw const FormatException('invalid trace row');
    }
    final t = ConversationTrace.fromJson(row);
    if (t == null) {
      continue;
    }
    traces.add(t);
  }
  return ConversationTracePage(conversationId: conversationId, traces: traces);
}

class ConversationTracePage {
  const ConversationTracePage({
    required this.conversationId,
    required this.traces,
  });

  final String conversationId;
  final List<ConversationTrace> traces;
}

// ---------------------------------------------------------------------------
// Routine pipelines (0.75.4)
// ---------------------------------------------------------------------------

class PipelineStepDef {
  const PipelineStepDef({required this.kind, required this.summary});

  final String kind;
  final String summary;
}

class PipelineInfo {
  const PipelineInfo({
    required this.id,
    required this.name,
    required this.description,
    required this.steps,
    required this.enabled,
    required this.updatedAt,
  });

  final String id;
  final String name;
  final String description;
  final List<PipelineStepDef> steps;
  final bool enabled;
  final String updatedAt;
}

class PipelineStepLog {
  const PipelineStepLog({
    required this.index,
    required this.kind,
    required this.status,
    required this.startedAt,
    this.finishedAt,
    this.error,
    this.outputPreview,
  });

  final int index;
  final String kind;
  final String status;
  final String startedAt;
  final String? finishedAt;
  final String? error;
  final String? outputPreview;
}

class PipelineRunInfo {
  const PipelineRunInfo({
    required this.id,
    required this.pipelineId,
    required this.status,
    required this.currentStep,
    required this.steps,
    this.startedAt,
    this.finishedAt,
    this.error,
  });

  final String id;
  final String pipelineId;
  final String status;
  final int currentStep;
  final List<PipelineStepLog> steps;
  final String? startedAt;
  final String? finishedAt;
  final String? error;
}

String _pipelineStepSummary(Map<String, dynamic> step) {
  final kind = step['kind'] is String ? step['kind'] as String : '';
  switch (kind) {
    case 'fetch_source':
      return _cleanOrEmpty(step, 'url', _maxUrl);
    case 'rag_search':
      return _cleanOrEmpty(step, 'query', 2000);
    case 'sql_read':
      return _cleanOrEmpty(step, 'target', _maxKind);
    case 'extract':
      final from = _cleanOrEmpty(step, 'from', _maxName);
      final pattern = _cleanOrEmpty(step, 'pattern', 2000);
      return '$from → $pattern';
    case 'deliver_brief':
      return _cleanOrEmpty(step, 'title', _maxName).isEmpty
          ? 'Brief'
          : _cleanOrEmpty(step, 'title', _maxName);
    default:
      return '';
  }
}

List<PipelineInfo>? parsePipelines(Map<String, dynamic> value) {
  final rows = value['pipelines'];
  if (rows is! List || rows.length > _maxRoutines) {
    return null;
  }
  final pipelines = <PipelineInfo>[];
  for (final row in rows) {
    if (row is! Map<String, dynamic>) {
      continue;
    }
    final id = _clean(row, 'id', _maxName);
    if (id == null) {
      continue;
    }
    final rawSteps = row['steps'];
    final steps = <PipelineStepDef>[];
    if (rawSteps is List) {
      for (final s in rawSteps.take(50)) {
        if (s is Map<String, dynamic>) {
          steps.add(PipelineStepDef(
            kind: _cleanOrEmpty(s, 'kind', _maxKind),
            summary: _pipelineStepSummary(s),
          ));
        }
      }
    }
    pipelines.add(PipelineInfo(
      id: id,
      name: _cleanOrEmpty(row, 'name', _maxName),
      description: _cleanOrEmpty(row, 'description', _maxGoal),
      steps: steps,
      enabled: row['enabled'] == true,
      updatedAt: _cleanOrEmpty(row, 'updated_at', _maxTime),
    ));
  }
  return pipelines;
}

List<PipelineRunInfo>? parsePipelineRuns(Map<String, dynamic> value) {
  final rows = value['runs'];
  if (rows is! List || rows.length > _maxActive) {
    return null;
  }
  final runs = <PipelineRunInfo>[];
  for (final row in rows) {
    if (row is! Map<String, dynamic>) {
      continue;
    }
    final id = _clean(row, 'id', _maxName);
    if (id == null) {
      continue;
    }
    final steps = <PipelineStepLog>[];
    final cursor = row['cursor'];
    if (cursor is Map<String, dynamic>) {
      final rawSteps = cursor['steps'];
      if (rawSteps is List) {
        for (final s in rawSteps.take(50)) {
          if (s is Map<String, dynamic>) {
            steps.add(PipelineStepLog(
              index: (s['index'] is num) ? (s['index'] as num).toInt() : 0,
              kind: _cleanOrEmpty(s, 'kind', _maxKind),
              status: _cleanOrEmpty(s, 'status', _maxName),
              startedAt: _cleanOrEmpty(s, 'started_at', _maxTime),
              finishedAt: _optStr(s, 'finished_at', _maxTime),
              error: _optStr(s, 'error', _maxError),
              outputPreview: _optStr(s, 'output_preview', 2000),
            ));
          }
        }
      }
    }
    runs.add(PipelineRunInfo(
      id: id,
      pipelineId: _cleanOrEmpty(row, 'pipeline_id', _maxName),
      status: _cleanOrEmpty(row, 'status', _maxName),
      currentStep: (row['current_step'] is num) ? (row['current_step'] as num).toInt() : 0,
      steps: steps,
      startedAt: _optStr(row, 'started_at', _maxTime),
      finishedAt: _optStr(row, 'finished_at', _maxTime),
      error: _optStr(row, 'error', _maxError),
    ));
  }
  return runs;
}
