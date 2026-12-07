// Governance, overview, boundary rules, skill proposals, and audit models
// aligned with SeraBot server & desktop `0.75.1`–`0.75.2`.

class OverviewPausedRoutine {
  const OverviewPausedRoutine({
    required this.name,
    this.consecutiveFailures = 0,
    this.pausedReason,
  });

  factory OverviewPausedRoutine.fromJson(Map<String, dynamic> json) {
    final reason = json['paused_reason']?.toString().trim();
    return OverviewPausedRoutine(
      name: json['name']?.toString() ?? '',
      consecutiveFailures: (json['consecutive_failures'] as num?)?.toInt() ?? 0,
      pausedReason: reason != null && reason.isNotEmpty ? reason : null,
    );
  }

  final String name;
  final int consecutiveFailures;
  final String? pausedReason;
}

class OverviewSummary {
  const OverviewSummary({
    this.pendingApprovals = 0,
    this.pausedRoutines = const [],
    this.pendingSkillProposals = 0,
    this.activeBoundaries = 0,
    this.boundaryHits = 0,
    this.customToolsEnabled = 0,
    this.pythonReady = false,
  });

  factory OverviewSummary.fromJson(Map<String, dynamic> json) {
    final rawPaused = json['paused_routines'] as List<dynamic>? ?? const [];
    return OverviewSummary(
      pendingApprovals: (json['pending_approvals'] as num?)?.toInt() ?? 0,
      pausedRoutines: rawPaused
          .whereType<Map<String, dynamic>>()
          .map(OverviewPausedRoutine.fromJson)
          .where((r) => r.name.isNotEmpty)
          .toList(),
      pendingSkillProposals:
          (json['pending_skill_proposals'] as num?)?.toInt() ?? 0,
      activeBoundaries: (json['active_boundaries'] as num?)?.toInt() ?? 0,
      boundaryHits: (json['boundary_hits'] as num?)?.toInt() ?? 0,
      customToolsEnabled: (json['custom_tools_enabled'] as num?)?.toInt() ?? 0,
      pythonReady: json['python_ready'] as bool? ?? false,
    );
  }

  final int pendingApprovals;
  final List<OverviewPausedRoutine> pausedRoutines;
  final int pendingSkillProposals;
  final int activeBoundaries;
  final int boundaryHits;
  final int customToolsEnabled;
  final bool pythonReady;
}

class BoundaryRule {
  const BoundaryRule({
    required this.id,
    this.userId = '',
    required this.name,
    this.description = '',
    this.enabled = true,
    this.botPattern = '*',
    this.toolPattern = '*',
    this.argContains = '',
    this.hostPattern = '',
    required this.action,
    this.hitCount = 0,
    this.lastHitAt,
    this.createdAt = '',
    this.updatedAt = '',
  });

  factory BoundaryRule.fromJson(Map<String, dynamic> json) {
    final last = json['last_hit_at']?.toString().trim();
    return BoundaryRule(
      id: json['id']?.toString() ?? '',
      userId: json['user_id']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      enabled: json['enabled'] as bool? ?? true,
      botPattern: json['bot_pattern']?.toString() ?? '*',
      toolPattern: json['tool_pattern']?.toString() ?? '*',
      argContains: json['arg_contains']?.toString() ?? '',
      hostPattern: json['host_pattern']?.toString() ?? '',
      action: json['action']?.toString() ?? 'deny',
      hitCount: (json['hit_count'] as num?)?.toInt() ?? 0,
      lastHitAt: last != null && last.isNotEmpty ? last : null,
      createdAt: json['created_at']?.toString() ?? '',
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String id;
  final String userId;
  final String name;
  final String description;
  final bool enabled;
  final String botPattern;
  final String toolPattern;
  final String argContains;
  final String hostPattern;
  final String action;
  final int hitCount;
  final String? lastHitAt;
  final String createdAt;
  final String updatedAt;

  bool get isDeny => action == 'deny';

  BoundaryRuleInput toInput({bool? overrideEnabled}) => BoundaryRuleInput(
        name: name,
        description: description,
        enabled: overrideEnabled ?? enabled,
        botPattern: botPattern,
        toolPattern: toolPattern,
        argContains: argContains,
        hostPattern: hostPattern,
        action: action,
      );
}

class BoundaryRuleInput {
  const BoundaryRuleInput({
    required this.name,
    this.description = '',
    this.enabled = true,
    this.botPattern = '*',
    this.toolPattern = '*',
    this.argContains = '',
    this.hostPattern = '',
    this.action = 'deny',
  });

  final String name;
  final String description;
  final bool enabled;
  final String botPattern;
  final String toolPattern;
  final String argContains;
  final String hostPattern;
  final String action;

  Map<String, dynamic> toJson() => {
        'name': name.trim(),
        'description': description.trim(),
        'enabled': enabled,
        'bot_pattern': botPattern.trim().isEmpty ? '*' : botPattern.trim(),
        'tool_pattern': toolPattern.trim().isEmpty ? '*' : toolPattern.trim(),
        'arg_contains': argContains.trim(),
        'host_pattern': hostPattern.trim(),
        'action': action,
      };
}

class BoundaryDryRunMatch {
  const BoundaryDryRunMatch({
    required this.auditId,
    required this.at,
    required this.event,
    this.tool = '',
    this.bot = '',
    this.destination,
    this.preview = '',
  });

  factory BoundaryDryRunMatch.fromJson(Map<String, dynamic> json) {
    final dest = json['destination']?.toString().trim();
    return BoundaryDryRunMatch(
      auditId: (json['audit_id'] as num?)?.toInt() ?? 0,
      at: json['at']?.toString() ?? '',
      event: json['event']?.toString() ?? '',
      tool: json['tool']?.toString() ?? '',
      bot: json['bot']?.toString() ?? '',
      destination: dest != null && dest.isNotEmpty ? dest : null,
      preview: json['preview']?.toString() ?? '',
    );
  }

  final int auditId;
  final String at;
  final String event;
  final String tool;
  final String bot;
  final String? destination;
  final String preview;
}

class BoundaryDryRunReport {
  const BoundaryDryRunReport({
    this.scanned = 0,
    this.matchedCount = 0,
    this.matches = const [],
  });

  factory BoundaryDryRunReport.fromJson(Map<String, dynamic> json) {
    final raw = json['matches'] as List<dynamic>? ?? const [];
    return BoundaryDryRunReport(
      scanned: (json['scanned'] as num?)?.toInt() ?? 0,
      matchedCount: (json['matched_count'] as num?)?.toInt() ?? 0,
      matches: raw
          .whereType<Map<String, dynamic>>()
          .map(BoundaryDryRunMatch.fromJson)
          .toList(),
    );
  }

  final int scanned;
  final int matchedCount;
  final List<BoundaryDryRunMatch> matches;
}

class SkillProposal {
  const SkillProposal({
    required this.id,
    this.userId = '',
    required this.slug,
    required this.name,
    this.description = '',
    this.body = '',
    this.rationale = '',
    this.sourceConversationId,
    this.sourceBot,
    this.status = 'pending',
    this.createdAt = '',
    this.decidedAt,
  });

  factory SkillProposal.fromJson(Map<String, dynamic> json) {
    String? optStr(String key) {
      final v = json[key]?.toString().trim();
      return v != null && v.isNotEmpty ? v : null;
    }

    return SkillProposal(
      id: json['id']?.toString() ?? '',
      userId: json['user_id']?.toString() ?? '',
      slug: json['slug']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      body: json['body']?.toString() ?? '',
      rationale: json['rationale']?.toString() ?? '',
      sourceConversationId: optStr('source_conversation_id'),
      sourceBot: optStr('source_bot'),
      status: json['status']?.toString() ?? 'pending',
      createdAt: json['created_at']?.toString() ?? '',
      decidedAt: optStr('decided_at'),
    );
  }

  final String id;
  final String userId;
  final String slug;
  final String name;
  final String description;
  final String body;
  final String rationale;
  final String? sourceConversationId;
  final String? sourceBot;
  final String status;
  final String createdAt;
  final String? decidedAt;
}

class AuditCategoryFilter {
  const AuditCategoryFilter(this.eventPrefix, this.label);
  final String eventPrefix;
  final String label;
}

const auditCategoryFilters = <AuditCategoryFilter>[
  AuditCategoryFilter('', 'All'),
  AuditCategoryFilter('approval.*', 'Approvals'),
  AuditCategoryFilter('boundary.*', 'Boundaries'),
  AuditCategoryFilter('routine.*', 'Routines'),
  AuditCategoryFilter('skill.*', 'Skills'),
  AuditCategoryFilter('tool.*', 'Tools'),
];

class AuditEntryRecord {
  const AuditEntryRecord({
    required this.id,
    required this.at,
    required this.actor,
    required this.event,
    this.tool,
    this.taskId,
    this.approvalId,
    this.actionId,
    this.policyVersion,
    this.details,
  });

  factory AuditEntryRecord.fromJson(Map<String, dynamic> json) {
    String? optStr(String key) {
      final v = json[key]?.toString().trim();
      return v != null && v.isNotEmpty ? v : null;
    }

    return AuditEntryRecord(
      id: (json['id'] as num?)?.toInt() ?? 0,
      at: json['at']?.toString() ?? '',
      actor: json['actor']?.toString() ?? '',
      event: json['event']?.toString() ?? '',
      tool: optStr('tool'),
      taskId: optStr('task_id'),
      approvalId: optStr('approval_id'),
      actionId: optStr('action_id'),
      policyVersion: optStr('policy_version'),
      details: json['details'],
    );
  }

  final int id;
  final String at;
  final String actor;
  final String event;
  final String? tool;
  final String? taskId;
  final String? approvalId;
  final String? actionId;
  final String? policyVersion;
  final Object? details;
}
