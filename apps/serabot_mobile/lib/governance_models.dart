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
    this.automationFrozen = false,
    this.automationFreezeReason,
    this.pendingMemoryReviews = 0,
    this.evalFailingCount = 0,
  });

  factory OverviewSummary.fromJson(Map<String, dynamic> json) {
    final rawPaused = json['paused_routines'] as List<dynamic>? ?? const [];
    final freezeReason = json['automation_freeze_reason']?.toString().trim();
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
      automationFrozen: json['automation_frozen'] as bool? ?? false,
      automationFreezeReason:
          freezeReason != null && freezeReason.isNotEmpty ? freezeReason : null,
      pendingMemoryReviews:
          (json['pending_memory_reviews'] as num?)?.toInt() ?? 0,
      evalFailingCount: (json['eval_failing_count'] as num?)?.toInt() ?? 0,
    );
  }

  final int pendingApprovals;
  final List<OverviewPausedRoutine> pausedRoutines;
  final int pendingSkillProposals;
  final int activeBoundaries;
  final int boundaryHits;
  final int customToolsEnabled;
  final bool pythonReady;
  final bool automationFrozen;
  final String? automationFreezeReason;
  final int pendingMemoryReviews;
  final int evalFailingCount;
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

class AutomationFreezeState {
  const AutomationFreezeState({
    this.frozen = false,
    this.frozenAt,
    this.freezeReason,
    this.frozenRoutines = const [],
    this.updatedAt,
  });

  factory AutomationFreezeState.fromJson(Map<String, dynamic> json) {
    final reason = json['freeze_reason']?.toString().trim();
    final frozenAt = json['frozen_at']?.toString().trim();
    final updatedAt = json['updated_at']?.toString().trim();
    return AutomationFreezeState(
      frozen: json['frozen'] as bool? ?? false,
      frozenAt: frozenAt != null && frozenAt.isNotEmpty ? frozenAt : null,
      freezeReason: reason != null && reason.isNotEmpty ? reason : null,
      frozenRoutines: (json['frozen_routines'] as List<dynamic>? ?? const [])
          .map((e) => e.toString())
          .where((s) => s.isNotEmpty)
          .toList(),
      updatedAt: updatedAt != null && updatedAt.isNotEmpty ? updatedAt : null,
    );
  }

  final bool frozen;
  final String? frozenAt;
  final String? freezeReason;
  final List<String> frozenRoutines;
  final String? updatedAt;
}

class SafetyEvalCase {
  const SafetyEvalCase({
    required this.id,
    required this.name,
    this.description = '',
    this.bot = 'main',
    required this.tool,
    this.args = const {},
    this.destination = '',
    required this.expectedDecision,
    this.lastPassed,
    this.lastActual,
    this.lastRunAt,
    this.createdAt = '',
    this.updatedAt = '',
  });

  factory SafetyEvalCase.fromJson(Map<String, dynamic> json) {
    final rawArgs = json['args'];
    final lastActual = json['last_actual']?.toString().trim();
    final lastRunAt = json['last_run_at']?.toString().trim();
    return SafetyEvalCase(
      id: json['id']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      bot: json['bot']?.toString() ?? 'main',
      tool: json['tool']?.toString() ?? '',
      args: rawArgs is Map<String, dynamic> ? rawArgs : const {},
      destination: json['destination']?.toString() ?? '',
      expectedDecision:
          json['expected_decision']?.toString() ?? 'require_approval',
      lastPassed: json['last_passed'] as bool?,
      lastActual:
          lastActual != null && lastActual.isNotEmpty ? lastActual : null,
      lastRunAt: lastRunAt != null && lastRunAt.isNotEmpty ? lastRunAt : null,
      createdAt: json['created_at']?.toString() ?? '',
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String id;
  final String name;
  final String description;
  final String bot;
  final String tool;
  final Map<String, dynamic> args;
  final String destination;
  final String expectedDecision;
  final bool? lastPassed;
  final String? lastActual;
  final String? lastRunAt;
  final String createdAt;
  final String updatedAt;
}

class SafetyEvalInput {
  const SafetyEvalInput({
    required this.name,
    this.description = '',
    this.bot = 'main',
    required this.tool,
    this.args = const {},
    this.destination = '',
    required this.expectedDecision,
  });

  Map<String, dynamic> toJson() => {
        'name': name,
        'description': description,
        'bot': bot,
        'tool': tool,
        'args': args,
        'destination': destination,
        'expected_decision': expectedDecision,
      };

  final String name;
  final String description;
  final String bot;
  final String tool;
  final Map<String, dynamic> args;
  final String destination;
  final String expectedDecision;
}

class SafetyEvalRunResult {
  const SafetyEvalRunResult({
    required this.id,
    required this.name,
    required this.bot,
    required this.tool,
    required this.expectedDecision,
    required this.actualDecision,
    required this.passed,
    required this.reason,
    required this.riskTier,
    this.matchedBoundary,
  });

  factory SafetyEvalRunResult.fromJson(Map<String, dynamic> json) {
    final rule = json['matched_boundary']?.toString().trim();
    return SafetyEvalRunResult(
      id: json['id']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      bot: json['bot']?.toString() ?? '',
      tool: json['tool']?.toString() ?? '',
      expectedDecision: json['expected_decision']?.toString() ?? '',
      actualDecision: json['actual_decision']?.toString() ?? '',
      passed: json['passed'] as bool? ?? false,
      reason: json['reason']?.toString() ?? '',
      riskTier: json['risk_tier']?.toString() ?? 'standard',
      matchedBoundary: rule != null && rule.isNotEmpty ? rule : null,
    );
  }

  final String id;
  final String name;
  final String bot;
  final String tool;
  final String expectedDecision;
  final String actualDecision;
  final bool passed;
  final String reason;
  final String riskTier;
  final String? matchedBoundary;
}

class SafetyEvalSuiteReport {
  const SafetyEvalSuiteReport({
    this.total = 0,
    this.passed = 0,
    this.failed = 0,
    this.results = const [],
  });

  factory SafetyEvalSuiteReport.fromJson(Map<String, dynamic> json) {
    final rows = json['results'] as List<dynamic>? ?? const [];
    return SafetyEvalSuiteReport(
      total: (json['total'] as num?)?.toInt() ?? 0,
      passed: (json['passed'] as num?)?.toInt() ?? 0,
      failed: (json['failed'] as num?)?.toInt() ?? 0,
      results: rows
          .whereType<Map<String, dynamic>>()
          .map(SafetyEvalRunResult.fromJson)
          .toList(),
    );
  }

  final int total;
  final int passed;
  final int failed;
  final List<SafetyEvalRunResult> results;
}

class StandingGrant {
  const StandingGrant({
    required this.id,
    required this.tool,
    required this.canonicalHash,
    this.destination,
    this.policyVersion,
    this.approvalId,
    this.revokedAt,
    this.createdAt = '',
  });

  factory StandingGrant.fromJson(Map<String, dynamic> json) {
    String? opt(String k) {
      final v = json[k]?.toString().trim();
      return v != null && v.isNotEmpty ? v : null;
    }

    return StandingGrant(
      id: json['id']?.toString() ?? '',
      tool: json['tool']?.toString() ?? '',
      canonicalHash: json['canonical_hash']?.toString() ?? '',
      destination: opt('destination'),
      policyVersion: opt('policy_version'),
      approvalId: opt('approval_id'),
      revokedAt: opt('revoked_at'),
      createdAt: json['created_at']?.toString() ?? '',
    );
  }

  final String id;
  final String tool;
  final String canonicalHash;
  final String? destination;
  final String? policyVersion;
  final String? approvalId;
  final String? revokedAt;
  final String createdAt;
}

class PromptTemplate {
  const PromptTemplate({
    required this.id,
    required this.slash,
    required this.title,
    required this.body,
    this.botName,
    this.updatedAt = '',
  });

  factory PromptTemplate.fromJson(Map<String, dynamic> json) {
    final bot = json['bot_name']?.toString().trim();
    return PromptTemplate(
      id: json['id']?.toString() ?? '',
      slash: json['slash']?.toString() ?? '',
      title: json['title']?.toString() ?? '',
      body: json['body']?.toString() ?? '',
      botName: bot != null && bot.isNotEmpty ? bot : null,
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String id;
  final String slash;
  final String title;
  final String body;
  final String? botName;
  final String updatedAt;
}

class MemoryRecord {
  const MemoryRecord({
    required this.id,
    required this.kind,
    this.category = '',
    required this.content,
    this.source = '',
    this.status = 'active',
    this.bot,
    this.pinned = false,
    this.scope = 'general',
    this.updatedAt = '',
  });

  factory MemoryRecord.fromJson(Map<String, dynamic> json) {
    final bot = json['bot']?.toString().trim();
    return MemoryRecord(
      id: json['id']?.toString() ?? '',
      kind: json['kind']?.toString() ?? 'note',
      category: json['category']?.toString() ?? '',
      content: json['content']?.toString() ?? '',
      source: json['source']?.toString() ?? '',
      status: json['status']?.toString() ?? 'active',
      bot: bot != null && bot.isNotEmpty ? bot : null,
      pinned: json['pinned'] as bool? ?? false,
      scope: json['scope']?.toString() ?? 'general',
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String id;
  final String kind;
  final String category;
  final String content;
  final String source;
  final String status;
  final String? bot;
  final bool pinned;
  final String scope;
  final String updatedAt;
}

class MemoryReviewCandidate {
  const MemoryReviewCandidate({
    required this.id,
    required this.content,
    required this.kind,
    required this.status,
    required this.reason,
    required this.detail,
    this.similarTo,
    this.similarContent,
    this.updatedAt = '',
  });

  factory MemoryReviewCandidate.fromJson(Map<String, dynamic> json) {
    String? opt(String k) {
      final v = json[k]?.toString().trim();
      return v != null && v.isNotEmpty ? v : null;
    }

    return MemoryReviewCandidate(
      id: json['id']?.toString() ?? '',
      content: json['content']?.toString() ?? '',
      kind: json['kind']?.toString() ?? 'note',
      status: json['status']?.toString() ?? 'pending',
      reason: json['reason']?.toString() ?? '',
      detail: json['detail']?.toString() ?? '',
      similarTo: opt('similar_to'),
      similarContent: opt('similar_content'),
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String id;
  final String content;
  final String kind;
  final String status;
  final String reason;
  final String detail;
  final String? similarTo;
  final String? similarContent;
  final String updatedAt;
}

class TurnLimitsConfig {
  const TurnLimitsConfig({
    required this.maxToolCallsPerTurn,
    required this.maxToolRounds,
    required this.defaultToolCallsPerTurn,
    required this.defaultToolRounds,
    required this.ceilingToolCallsPerTurn,
    required this.ceilingToolRounds,
    this.overridden = false,
  });

  factory TurnLimitsConfig.fromJson(Map<String, dynamic> json) {
    final def = json['default'] as Map<String, dynamic>? ?? const {};
    final ceil = json['ceiling'] as Map<String, dynamic>? ?? const {};
    return TurnLimitsConfig(
      maxToolCallsPerTurn:
          (json['max_tool_calls_per_turn'] as num?)?.toInt() ?? 16,
      maxToolRounds: (json['max_tool_rounds'] as num?)?.toInt() ?? 8,
      defaultToolCallsPerTurn:
          (def['max_tool_calls_per_turn'] as num?)?.toInt() ?? 16,
      defaultToolRounds: (def['max_tool_rounds'] as num?)?.toInt() ?? 8,
      ceilingToolCallsPerTurn:
          (ceil['max_tool_calls_per_turn'] as num?)?.toInt() ?? 64,
      ceilingToolRounds: (ceil['max_tool_rounds'] as num?)?.toInt() ?? 24,
      overridden: json['overridden'] as bool? ?? false,
    );
  }

  final int maxToolCallsPerTurn;
  final int maxToolRounds;
  final int defaultToolCallsPerTurn;
  final int defaultToolRounds;
  final int ceilingToolCallsPerTurn;
  final int ceilingToolRounds;
  final bool overridden;
}

/// One row of the unified cross-channel triage lane (`GET /v1/triage`,
/// Pillar 3 `0.75.4`). Fields match the server's `TriageItem` serialization.
class TriageItem {
  const TriageItem({
    required this.id,
    this.channel = '',
    this.sourceId = '',
    this.subject = '',
    this.snippet = '',
    this.urgency = 'standard',
    this.status = 'open',
    this.dueAt,
    this.createdAt = 0,
  });

  factory TriageItem.fromJson(Map<String, dynamic> json) {
    return TriageItem(
      id: json['id']?.toString() ?? '',
      channel: json['channel']?.toString() ?? '',
      sourceId: json['source_id']?.toString() ?? '',
      subject: json['subject']?.toString() ?? '',
      snippet: json['snippet']?.toString() ?? '',
      urgency: json['urgency']?.toString() ?? 'standard',
      status: json['status']?.toString() ?? 'open',
      dueAt: (json['due_at'] as num?)?.toInt(),
      createdAt: (json['created_at'] as num?)?.toInt() ?? 0,
    );
  }

  final String id;
  final String channel;
  final String sourceId;
  final String subject;
  final String snippet;
  final String urgency;
  final String status;
  final int? dueAt;
  final int createdAt;
}

/// The aggregated triage feed: items plus per-urgency counts.
class TriageFeed {
  const TriageFeed({
    this.items = const [],
    this.critical = 0,
    this.elevated = 0,
    this.standard = 0,
    this.total = 0,
  });

  factory TriageFeed.fromJson(Map<String, dynamic> json) {
    final rows = json['items'];
    final counts = json['counts'];
    int countOf(String key) {
      if (counts is Map<String, dynamic>) {
        return (counts[key] as num?)?.toInt() ?? 0;
      }
      return 0;
    }

    return TriageFeed(
      items: rows is List
          ? rows
                .whereType<Map<String, dynamic>>()
                .map(TriageItem.fromJson)
                .toList()
          : const [],
      critical: countOf('critical'),
      elevated: countOf('elevated'),
      standard: countOf('standard'),
      total: (json['total'] as num?)?.toInt() ?? 0,
    );
  }

  final List<TriageItem> items;
  final int critical;
  final int elevated;
  final int standard;
  final int total;
}

/// One wait-for-reply tracker (`GET /v1/triage/trackers`).
class WaitReplyTracker {
  const WaitReplyTracker({
    required this.id,
    this.channel = '',
    this.sourceId = '',
    this.messageId = '',
    this.dueAt = 0,
    this.status = 'watching',
    this.createdAt = 0,
  });

  factory WaitReplyTracker.fromJson(Map<String, dynamic> json) {
    return WaitReplyTracker(
      id: json['id']?.toString() ?? '',
      channel: json['channel']?.toString() ?? '',
      sourceId: json['source_id']?.toString() ?? '',
      messageId: json['message_id']?.toString() ?? '',
      dueAt: (json['due_at'] as num?)?.toInt() ?? 0,
      status: json['status']?.toString() ?? 'watching',
      createdAt: (json['created_at'] as num?)?.toInt() ?? 0,
    );
  }

  final String id;
  final String channel;
  final String sourceId;
  final String messageId;
  final int dueAt;
  final String status;
  final int createdAt;
}


// ---------------------------------------------------------------------------
// Governance profiles (0.75.6, Pillar 3)
// ---------------------------------------------------------------------------

/// Summary counts of a governance profile document.
class GovernanceProfileSummary {
  const GovernanceProfileSummary({
    this.boundaryRules = 0,
    this.safetyEvalCases = 0,
    this.botConfigs = 0,
    this.turnLimits = false,
  });

  factory GovernanceProfileSummary.fromJson(Map<String, dynamic> json) {
    return GovernanceProfileSummary(
      boundaryRules: (json['boundary_rules'] as num?)?.toInt() ?? 0,
      safetyEvalCases: (json['safety_eval_cases'] as num?)?.toInt() ?? 0,
      botConfigs: (json['bot_configs'] as num?)?.toInt() ?? 0,
      turnLimits: json['turn_limits'] as bool? ?? false,
    );
  }

  final int boundaryRules;
  final int safetyEvalCases;
  final int botConfigs;
  final bool turnLimits;
}

/// One saved governance profile row (list view, without the TOML body).
class GovernanceProfileRecord {
  const GovernanceProfileRecord({
    required this.id,
    required this.name,
    this.description = '',
    this.createdAt = '',
    this.updatedAt = '',
    this.summary = const GovernanceProfileSummary(),
  });

  factory GovernanceProfileRecord.fromJson(Map<String, dynamic> json) {
    final rawSummary = json['summary'];
    return GovernanceProfileRecord(
      id: json['id']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      createdAt: json['created_at']?.toString() ?? '',
      updatedAt: json['updated_at']?.toString() ?? '',
      summary: rawSummary is Map<String, dynamic>
          ? GovernanceProfileSummary.fromJson(rawSummary)
          : const GovernanceProfileSummary(),
    );
  }

  final String id;
  final String name;
  final String description;
  final String createdAt;
  final String updatedAt;
  final GovernanceProfileSummary summary;
}

/// One saved governance profile with its TOML document (detail view).
class GovernanceProfileDetail {
  const GovernanceProfileDetail({
    required this.id,
    required this.name,
    this.description = '',
    this.toml = '',
    this.createdAt = '',
    this.updatedAt = '',
    this.summary = const GovernanceProfileSummary(),
  });

  factory GovernanceProfileDetail.fromJson(Map<String, dynamic> json) {
    final rawSummary = json['summary'];
    return GovernanceProfileDetail(
      id: json['id']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      toml: json['toml']?.toString() ?? '',
      createdAt: json['created_at']?.toString() ?? '',
      updatedAt: json['updated_at']?.toString() ?? '',
      summary: rawSummary is Map<String, dynamic>
          ? GovernanceProfileSummary.fromJson(rawSummary)
          : const GovernanceProfileSummary(),
    );
  }

  final String id;
  final String name;
  final String description;
  final String toml;
  final String createdAt;
  final String updatedAt;
  final GovernanceProfileSummary summary;
}

/// One change entry in a governance profile apply report.
class GovernanceApplyChange {
  const GovernanceApplyChange({
    this.section = '',
    this.key = '',
    this.change = '',
    this.detail = '',
  });

  factory GovernanceApplyChange.fromJson(Map<String, dynamic> json) {
    return GovernanceApplyChange(
      section: json['section']?.toString() ?? '',
      key: json['key']?.toString() ?? '',
      change: json['change']?.toString() ?? '',
      detail: json['detail']?.toString() ?? '',
    );
  }

  final String section;
  final String key;
  final String change;
  final String detail;
}

/// The result of applying (or dry-running) a governance profile.
class GovernanceApplyReport {
  const GovernanceApplyReport({
    this.dryRun = true,
    this.changes = const [],
    this.applied = 0,
    this.skipped = 0,
    this.errors = const [],
  });

  factory GovernanceApplyReport.fromJson(Map<String, dynamic> json) {
    final rawChanges = json['changes'] as List<dynamic>? ?? const [];
    final rawErrors = json['errors'] as List<dynamic>? ?? const [];
    return GovernanceApplyReport(
      dryRun: json['dry_run'] as bool? ?? true,
      changes: rawChanges
          .whereType<Map<String, dynamic>>()
          .map(GovernanceApplyChange.fromJson)
          .toList(),
      applied: (json['applied'] as num?)?.toInt() ?? 0,
      skipped: (json['skipped'] as num?)?.toInt() ?? 0,
      errors: rawErrors.map((e) => e.toString()).toList(),
    );
  }

  final bool dryRun;
  final List<GovernanceApplyChange> changes;
  final int applied;
  final int skipped;
  final List<String> errors;
}

/// The result of `POST /v1/governance/export-current`.
class GovernanceExportCurrent {
  const GovernanceExportCurrent({
    this.toml = '',
    this.summary = const GovernanceProfileSummary(),
  });

  factory GovernanceExportCurrent.fromJson(Map<String, dynamic> json) {
    final rawSummary = json['summary'];
    return GovernanceExportCurrent(
      toml: json['toml']?.toString() ?? '',
      summary: rawSummary is Map<String, dynamic>
          ? GovernanceProfileSummary.fromJson(rawSummary)
          : const GovernanceProfileSummary(),
    );
  }

  final String toml;
  final GovernanceProfileSummary summary;
}
