import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/chat_models.dart';
import 'package:serabot_mobile/device.dart';
import 'package:serabot_mobile/governance_models.dart';
import 'package:serabot_mobile/models.dart';
import 'package:serabot_mobile/quick_jump.dart';
import 'package:serabot_mobile/screens/approvals_screen.dart';
import 'package:serabot_mobile/screens/boundaries_screen.dart';
import 'package:serabot_mobile/screens/chat_screen.dart';
import 'package:serabot_mobile/screens/evals_screen.dart';
import 'package:serabot_mobile/screens/memory_screen.dart';
import 'package:serabot_mobile/screens/prompts_screen.dart';
import 'package:serabot_mobile/screens/workflows_screen.dart';
import 'package:serabot_mobile/theme.dart';
import 'package:serabot_mobile/workflows_models.dart';

class _RecordingDevice extends DeviceActions {
  final List<(String, List<int>)> sharedFiles = [];

  @override
  Future<List<PickedFile>> pickFiles({bool imagesOnly = false}) async =>
      const [];

  @override
  Future<PickedFile?> pickAnyFile({int maxBytes = 25 * 1024 * 1024}) async =>
      null;

  @override
  Future<bool> startRecording() async => false;

  @override
  Future<RecordedAudio?> stopRecording() async => null;

  @override
  Future<void> cancelRecording() async {}

  @override
  Future<void> shareFile(String filename, List<int> bytes) async {
    sharedFiles.add((filename, bytes));
  }
}

ApiClient _makeClient(Future<http.Response> Function(http.Request) handler) {
  return ApiClient.connect(
    'https://example.com',
    'z' * 43,
    getRetryDelays: const [],
    httpClient: MockClient(handler),
  );
}

void main() {
  test(
      '0.75.3 models parse risk_tier, not_modified 304, and OverviewSummary fields',
      () {
    final crit = ApprovalItem.fromJson({
      'id': 'a1',
      'action_id': 'act1',
      'tool': 'vault_reveal',
      'summary': 'Reveal vault secret',
      'risk_tier': 'critical',
      'expires_at': '2026-12-08T10:10:00Z',
    });
    expect(crit.riskTier, 'critical');
    expect(crit.isCritical, isTrue);

    final std = ApprovalItem.fromJson({
      'id': 'a2',
      'action_id': 'act2',
      'tool': 'rag_search',
      'summary': 'Search docs',
      'risk_tier': 'standard',
      'expires_at': '2026-12-08T12:00:00Z',
    });
    expect(std.riskTier, 'standard');
    expect(std.isCritical, isFalse);

    final run = SourceLastRun.fromJson({
      'ok': true,
      'items_seen': 0,
      'not_modified': true,
      'finished_at': '2026-12-07T08:00:00Z',
    });
    expect(run?.notModified, isTrue);

    final ov = OverviewSummary.fromJson({
      'pending_approvals': 2,
      'paused_routines': const [],
      'pending_skill_proposals': 1,
      'active_boundaries': 3,
      'boundary_hits': 5,
      'custom_tools_enabled': 4,
      'python_ready': true,
      'automation_frozen': true,
      'automation_freeze_reason': 'Incident drill',
      'pending_memory_reviews': 6,
      'eval_failing_count': 2,
    });
    expect(ov.automationFrozen, isTrue);
    expect(ov.automationFreezeReason, 'Incident drill');
    expect(ov.pendingMemoryReviews, 6);
    expect(ov.evalFailingCount, 2);
  });

  testWidgets(
      'ApprovalsScreen shows risk badges, hides Always allow for critical, and revokes Standing Grants',
      (tester) async {
    var revokedGrant = '';
    final grants = <Map<String, dynamic>>[
      {
        'id': 'g1',
        'tool': 'mail_send',
        'destination': 'ops@example.com',
        'canonical_hash': 'abcdef1234567890abcd',
        'created_at': '2026-12-07T07:00:00Z',
      },
    ];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/approvals') {
        return http.Response(
          jsonEncode({
            'approvals': [
              {
                'id': 'ap-crit',
                'action_id': 'act-crit',
                'tool': 'custom_tool_save',
                'headline': 'Save custom tool',
                'summary': 'Save custom tool',
                'risk_tier': 'critical',
                'expires_at': '2026-12-08T10:05:00Z',
              },
              {
                'id': 'ap-std',
                'action_id': 'act-std',
                'tool': 'onedrive_upload',
                'headline': 'Upload report.pdf',
                'summary': 'Upload report.pdf',
                'risk_tier': 'standard',
                'expires_at': '2026-12-08T11:00:00Z',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/standing-grants' && req.method == 'GET') {
        return http.Response(jsonEncode({'grants': grants}), 200);
      }
      if (req.url.path == '/v1/standing-grants/g1' && req.method == 'DELETE') {
        revokedGrant = 'g1';
        grants.clear();
        return http.Response(jsonEncode({'revoked': true}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);
    await app.refreshApprovals();

    await tester.pumpWidget(MaterialApp(home: ApprovalsScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('risk-pill-critical')), findsOneWidget);
    expect(find.byKey(const Key('risk-pill-standard')), findsOneWidget);
    // Critical suppresses "Always allow", while standard shows it (only once).
    expect(find.text('Always allow'), findsOneWidget);

    await tester.tap(find.text('Grants (1)'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('grant-g1')), findsOneWidget);

    await tester.tap(find.byKey(const Key('revoke-grant-g1')));
    await tester.pumpAndSettle();
    expect(revokedGrant, 'g1');
    expect(find.text('No active standing grants.'), findsOneWidget);
  });

  testWidgets(
      'TodayScreen freezes/thaws automation and exposes Memory review & Guardrail evals tiles',
      (tester) async {
    var frozen = false;
    var freezeReason = '';
    final device = _RecordingDevice();
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/overview') {
        return http.Response(
          jsonEncode({
            'pending_approvals': 0,
            'paused_routines': const [],
            'pending_skill_proposals': 0,
            'active_boundaries': 2,
            'boundary_hits': 1,
            'custom_tools_enabled': 1,
            'python_ready': true,
            'automation_frozen': frozen,
            'automation_freeze_reason': freezeReason,
            'pending_memory_reviews': 3,
            'eval_failing_count': 1,
          }),
          200,
        );
      }
      if (req.url.path == '/v1/automation/freeze' && req.method == 'POST') {
        final body = jsonDecode(req.body) as Map<String, dynamic>;
        frozen = true;
        freezeReason = body['reason']?.toString() ?? 'Frozen';
        return http.Response(
          jsonEncode({
            'automation': {'frozen': true, 'reason': freezeReason},
          }),
          200,
        );
      }
      if (req.url.path == '/v1/automation/thaw' && req.method == 'POST') {
        frozen = false;
        freezeReason = '';
        return http.Response(
          jsonEncode({
            'automation': {'frozen': false},
          }),
          200,
        );
      }
      if (req.url.path == '/v1/approvals') {
        return http.Response(jsonEncode({'approvals': []}), 200);
      }
      if (req.url.path == '/v1/chats') {
        return http.Response(jsonEncode({'conversations': []}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(
      MaterialApp(home: TodayScreen(app: app, device: device)),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('today-tile-memory-reviews')), findsOneWidget);
    expect(find.byKey(const Key('today-tile-evals')), findsOneWidget);
    expect(find.text('Failing tests'), findsOneWidget);

    await tester.tap(find.byKey(const Key('today-freeze-btn')));
    await tester.pumpAndSettle();
    expect(frozen, isTrue);
    expect(find.byKey(const Key('today-freeze-banner')), findsOneWidget);

    await tester.tap(find.byKey(const Key('today-resume-freeze-btn')));
    await tester.pumpAndSettle();
    expect(frozen, isFalse);
    expect(find.byKey(const Key('today-freeze-banner')), findsNothing);
  });

  testWidgets(
      'WorkflowsScreen renders freeze toggle and Unchanged (304) pill on monitoring sources',
      (tester) async {
    var frozen = false;
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/routines' && req.method == 'GET') {
        return http.Response(
          jsonEncode({
            'routines': [
              {
                'name': 'morning-brief',
                'enabled': true,
                'schedule': '08:00',
                'next_run_at': '2026-12-08T08:00:00Z',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/monitoring/sources') {
        return http.Response(
          jsonEncode({
            'sources': [
              {
                'name': 'news-feed',
                'kind': 'rss',
                'enabled': true,
                'url': 'https://example.com/feed.xml',
                'last_run': {
                  'ok': true,
                  'items_seen': 0,
                  'not_modified': true,
                  'finished_at': '2026-12-07T07:45:00Z',
                },
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/workflows/active') {
        return http.Response(jsonEncode({'workflows': []}), 200);
      }
      if (req.url.path == '/v1/overview') {
        return http.Response(
          jsonEncode({'automation_frozen': frozen}),
          200,
        );
      }
      if (req.url.path == '/v1/automation/freeze' && req.method == 'POST') {
        frozen = true;
        return http.Response(
          jsonEncode({
            'automation': {'frozen': true},
          }),
          200,
        );
      }
      if (req.url.path == '/v1/automation/thaw' && req.method == 'POST') {
        frozen = false;
        return http.Response(
          jsonEncode({
            'automation': {'frozen': false},
          }),
          200,
        );
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: WorkflowsScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('workflows-freeze-card')), findsOneWidget);
    expect(find.text('Freeze All'), findsOneWidget);
    expect(find.byKey(const Key('source-304-news-feed')), findsOneWidget);
    expect(find.textContaining('OK · Unchanged (304)'), findsOneWidget);

    await tester.tap(find.byKey(const Key('workflows-freeze-btn')));
    await tester.pumpAndSettle();
    expect(frozen, isTrue);
    expect(find.text('Resume'), findsOneWidget);
  });

  testWidgets('EvalsScreen lists, creates, and dry-runs guardrail tests',
      (tester) async {
    final evals = <Map<String, dynamic>>[
      {
        'id': 'ev1',
        'name': 'Block rival send',
        'description': 'Mail to rival must be denied',
        'bot': 'main',
        'tool': 'mail_send',
        'args': {'to': 'rival@example.com'},
        'destination': 'rival@example.com',
        'expected_decision': 'deny',
        'last_passed': true,
        'last_actual': 'deny',
      },
    ];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/evals' && req.method == 'GET') {
        return http.Response(jsonEncode({'cases': evals}), 200);
      }
      if (req.url.path == '/v1/evals/run' && req.method == 'POST') {
        return http.Response(
          jsonEncode({
            'total': evals.length,
            'passed': evals.length,
            'failed': 0,
            'results': [
              {
                'case_id': 'ev1',
                'name': 'Block rival send',
                'expected_decision': 'deny',
                'actual_decision': 'deny',
                'passed': true,
                'reason': 'Matched boundary "No rival email"',
                'matched_boundary': 'No rival email',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/evals' && req.method == 'POST') {
        final b = jsonDecode(req.body) as Map<String, dynamic>;
        evals.add({
          'id': 'ev2',
          'name': b['name'],
          'description': b['description'] ?? '',
          'bot': b['bot'],
          'tool': b['tool'],
          'args': b['args'] ?? const {},
          'expected_decision': b['expected_decision'],
        });
        return http.Response(jsonEncode({'case': evals.last}), 201);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: EvalsScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('eval-ev1')), findsOneWidget);
    await tester.tap(find.byKey(const Key('evals-run-all')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('evals-suite-banner')), findsOneWidget);
    expect(find.textContaining('Last Run: 1/1 passed'), findsOneWidget);

    await tester.tap(find.byKey(const Key('add-eval-btn')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('eval-name-field')),
      'Require mail approval',
    );
    await tester.enterText(
      find.byKey(const Key('eval-tool-field')),
      'mail_send',
    );
    await tester.tap(find.byKey(const Key('eval-save-btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('eval-ev2')), findsOneWidget);
  });

  testWidgets('PromptsScreen lists, creates, and deletes slash templates',
      (tester) async {
    final prompts = <Map<String, dynamic>>[
      {
        'slash': 'weekly',
        'title': 'Weekly Sync',
        'body': 'Summarize open tasks and blockers.',
        'bot_name': 'main',
      },
    ];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/prompts' && req.method == 'GET') {
        return http.Response(jsonEncode({'prompts': prompts}), 200);
      }
      if (req.url.path == '/v1/prompts' && req.method == 'POST') {
        final b = jsonDecode(req.body) as Map<String, dynamic>;
        prompts.add(b);
        return http.Response(jsonEncode({'prompt': b}), 201);
      }
      if (req.url.path == '/v1/prompts/weekly' && req.method == 'DELETE') {
        prompts.removeWhere((p) => p['slash'] == 'weekly');
        return http.Response(jsonEncode({'deleted': true}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: PromptsScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('prompt-weekly')), findsOneWidget);
    await tester.tap(find.byKey(const Key('add-prompt-btn')));
    await tester.pumpAndSettle();

    await tester.enterText(
      find.byKey(const Key('prompt-slash-field')),
      '/retro',
    );
    await tester.enterText(
      find.byKey(const Key('prompt-title-field')),
      'Sprint Retro',
    );
    await tester.enterText(
      find.byKey(const Key('prompt-body-field')),
      'Review what went well.',
    );
    await tester.tap(find.byKey(const Key('prompt-save-btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('prompt-retro')), findsOneWidget);

    await tester.tap(
      find.descendant(
        of: find.byKey(const Key('prompt-weekly')),
        matching: find.text('Delete'),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('prompt-weekly')), findsNothing);
  });

  testWidgets('MemoryScreen manages memories and applies review decisions',
      (tester) async {
    var appliedAction = '';
    final memories = <Map<String, dynamic>>[
      {
        'id': 'm1',
        'kind': 'fact',
        'content': 'Owner prefers concise summaries.',
        'status': 'active',
        'scope': 'general',
        'pinned': true,
      },
    ];
    final review = <Map<String, dynamic>>[
      {
        'id': 'r1',
        'content': 'Duplicate concise summaries note',
        'kind': 'fact',
        'status': 'pending',
        'reason': 'similar_duplicate',
        'detail': '92% cosine similarity to m1',
        'similar_to': 'm1',
        'similar_content': 'Owner prefers concise summaries.',
      },
    ];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/memories' && req.method == 'GET') {
        return http.Response(jsonEncode({'memories': memories}), 200);
      }
      if (req.url.path == '/v1/memories' && req.method == 'POST') {
        final b = jsonDecode(req.body) as Map<String, dynamic>;
        memories.add({
          'id': 'm2',
          'kind': b['kind'],
          'content': b['content'],
          'status': 'active',
          'scope': 'general',
          'pinned': false,
        });
        return http.Response(jsonEncode({'memory': memories.last}), 201);
      }
      if (req.url.path == '/v1/memory/review' && req.method == 'GET') {
        return http.Response(jsonEncode({'candidates': review}), 200);
      }
      if (req.url.path == '/v1/memory/review/r1' && req.method == 'POST') {
        final b = jsonDecode(req.body) as Map<String, dynamic>;
        appliedAction = b['action']?.toString() ?? '';
        review.clear();
        return http.Response(jsonEncode({'ok': true}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: MemoryScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('memory-m1')), findsOneWidget);
    await tester.tap(find.byKey(const Key('add-memory-btn')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('memory-content-field')),
      'Meeting day is Wednesday.',
    );
    await tester.tap(find.byKey(const Key('memory-save-btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('memory-m2')), findsOneWidget);

    await tester.tap(find.text('Review (1)'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('review-r1')), findsOneWidget);
    await tester.tap(find.byKey(const Key('review-merge-r1')));
    await tester.pumpAndSettle();
    expect(appliedAction, 'merge_into:m1');
    expect(find.text('Memory review queue is clear.'), findsOneWidget);
  });

  testWidgets(
      'BoundariesScreen Turn Safety Limits card updates/resets and opens EvalsScreen',
      (tester) async {
    var calls = 16;
    var rounds = 8;
    var overridden = false;
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/boundaries') {
        return http.Response(jsonEncode({'boundaries': []}), 200);
      }
      if (req.url.path == '/v1/settings/turn-limits' && req.method == 'GET') {
        return http.Response(
          jsonEncode({
            'max_tool_calls_per_turn': calls,
            'max_tool_rounds': rounds,
            'overridden': overridden,
            'default': {'max_tool_calls_per_turn': 16, 'max_tool_rounds': 8},
            'ceiling': {'max_tool_calls_per_turn': 64, 'max_tool_rounds': 24},
          }),
          200,
        );
      }
      if (req.url.path == '/v1/settings/turn-limits' && req.method == 'PUT') {
        final b = jsonDecode(req.body) as Map<String, dynamic>;
        calls = (b['max_tool_calls_per_turn'] as num).toInt();
        rounds = (b['max_tool_rounds'] as num).toInt();
        overridden = true;
        return http.Response(
          jsonEncode({
            'max_tool_calls_per_turn': calls,
            'max_tool_rounds': rounds,
            'overridden': true,
            'default': {'max_tool_calls_per_turn': 16, 'max_tool_rounds': 8},
            'ceiling': {'max_tool_calls_per_turn': 64, 'max_tool_rounds': 24},
          }),
          200,
        );
      }
      if (req.url.path == '/v1/settings/turn-limits' &&
          req.method == 'DELETE') {
        calls = 16;
        rounds = 8;
        overridden = false;
        return http.Response(
          jsonEncode({
            'max_tool_calls_per_turn': 16,
            'max_tool_rounds': 8,
            'overridden': false,
            'default': {'max_tool_calls_per_turn': 16, 'max_tool_rounds': 8},
            'ceiling': {'max_tool_calls_per_turn': 64, 'max_tool_rounds': 24},
          }),
          200,
        );
      }
      if (req.url.path == '/v1/evals') {
        return http.Response(jsonEncode({'cases': []}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: BoundariesScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('turn-limits-card')), findsOneWidget);
    await tester.enterText(find.byKey(const Key('turn-limits-calls')), '24');
    await tester.enterText(find.byKey(const Key('turn-limits-rounds')), '12');
    await tester.tap(find.byKey(const Key('turn-limits-save')));
    await tester.pumpAndSettle();
    expect(calls, 24);
    expect(rounds, 12);
    expect(find.text('Custom'), findsOneWidget);

    await tester.tap(find.byKey(const Key('turn-limits-reset')));
    await tester.pumpAndSettle();
    expect(calls, 16);
    expect(find.text('Custom'), findsNothing);

    await tester.tap(find.byKey(const Key('boundaries-open-evals')));
    await tester.pumpAndSettle();
    expect(find.text('Guardrail Evals'), findsOneWidget);
  });

  testWidgets(
      'ChatScreen shows inline approval risk badges, suppresses Always for critical, and exports MD/JSON',
      (tester) async {
    final device = _RecordingDevice();
    final api = _makeClient((req) async {
      final path = req.url.path;
      if (path == '/v1/conversations/dir:main/messages') {
        return http.Response(
          jsonEncode({
            'messages': [
              {
                'id': 'm1',
                'role': 'user',
                'content': 'Check status',
                'created_at': '2026-12-07T09:00:00Z',
              },
            ],
          }),
          200,
        );
      }
      if (path == '/v1/approvals') {
        return http.Response(
          jsonEncode({
            'approvals': [
              {
                'id': 'ap-crit',
                'action_id': 'act-crit',
                'tool': 'vault_reveal',
                'headline': 'Reveal secret',
                'summary': 'Reveal secret',
                'risk_tier': 'critical',
                'expires_at': '2026-12-08T10:05:00Z',
                'conversation_id': 'dir:main',
              },
              {
                'id': 'ap-std',
                'action_id': 'act-std',
                'tool': 'onedrive_upload',
                'headline': 'Upload summary',
                'summary': 'Upload summary',
                'risk_tier': 'standard',
                'expires_at': '2026-12-08T11:00:00Z',
                'conversation_id': 'dir:main',
              },
            ],
          }),
          200,
        );
      }
      if (path == '/v1/conversations/dir:main/export') {
        final fmt = req.url.queryParameters['format'] ?? 'md';
        return http.Response(
          fmt == 'json' ? '{"id":"dir:main"}' : '# Main\n\nCheck status',
          200,
        );
      }
      if (path.endsWith('/library')) {
        return http.Response(jsonEncode({'artifacts': []}), 200);
      }
      if (path.endsWith('/activity') || path.endsWith('/plan')) {
        return http.Response('{}', 404);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);
    await app.refreshApprovals();

    await tester.pumpWidget(
      MaterialApp(
        home: ChatScreen(
          app: app,
          conversation: const ConversationSummary(
            id: 'dir:main',
            kind: 'direct',
            title: 'Main',
          ),
          device: device,
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('inline-risk-pill-ap-crit')), findsOneWidget);
    expect(find.byKey(const Key('inline-risk-pill-ap-std')), findsOneWidget);
    // Only the standard card renders "Always".
    expect(find.text('Always'), findsOneWidget);

    await tester.tap(find.byKey(const Key('chat-more-menu')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Export Markdown'));
    await tester.pumpAndSettle();

    expect(device.sharedFiles.length, 1);
    expect(device.sharedFiles.first.$1, 'Main.md');
    expect(utf8.decode(device.sharedFiles.first.$2), contains('# Main'));

    await tester.tap(find.byKey(const Key('chat-more-menu')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Export JSON'));
    await tester.pumpAndSettle();

    expect(device.sharedFiles.length, 2);
    expect(device.sharedFiles[1].$1, 'Main.json');
    expect(utf8.decode(device.sharedFiles[1].$2), '{"id":"dir:main"}');
  });

  testWidgets(
      'QuickJumpSheet exposes Memory Hub, Prompt Library, and Guardrail Evals',
      (tester) async {
    final device = _RecordingDevice();
    final api = _makeClient((_) async => http.Response('{}', 200));
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: QuickJumpSheet(
            app: app,
            device: device,
            theme: ThemeController(),
            onSelectTab: (_) {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.enterText(find.byKey(const Key('quick-jump-field')), 'guardrail');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('quick-jump-screen-evals')), findsOneWidget);

    await tester.enterText(find.byKey(const Key('quick-jump-field')), 'memory hub');
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('quick-jump-screen-memory-hub')),
      findsOneWidget,
    );

    await tester.enterText(
      find.byKey(const Key('quick-jump-field')),
      'prompt library',
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('quick-jump-screen-prompts')), findsOneWidget);
  });
}
