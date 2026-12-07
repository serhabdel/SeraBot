import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/chat_models.dart';
import 'package:serabot_mobile/device.dart';
import 'package:serabot_mobile/models.dart';
import 'package:serabot_mobile/quick_jump.dart';
import 'package:serabot_mobile/screens/approvals_screen.dart';
import 'package:serabot_mobile/screens/audit_screen.dart';
import 'package:serabot_mobile/screens/bots_screen.dart';
import 'package:serabot_mobile/screens/boundaries_screen.dart';
import 'package:serabot_mobile/screens/chats_screen.dart';
import 'package:serabot_mobile/screens/skill_proposals_screen.dart';
import 'package:serabot_mobile/screens/tools_studio_screen.dart';
import 'package:serabot_mobile/screens/workflows_screen.dart';
import 'package:serabot_mobile/theme.dart';

class _RecordingDevice extends DeviceActions {
  String? sharedFilename;
  List<int>? sharedBytes;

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
    sharedFilename = filename;
    sharedBytes = bytes;
  }
}

ApiClient _makeClient(Future<http.Response> Function(http.Request) handler) {
  return ApiClient.connect(
    'https://example.com',
    'z' * 43,
    httpClient: MockClient(handler),
  );
}

void main() {
  test('splitApprovalSummary extracts headline and technical payload', () {
    final multi = splitApprovalSummary(
      'Send email to alice@example.com\nPayload: {"to":"alice@example.com"}',
    );
    expect(multi.headline, 'Send email to alice@example.com');
    expect(multi.payload, '{"to":"alice@example.com"}');

    final overridden = splitApprovalSummary(
      'Fallback\nPayload: {"x":1}',
      headline: 'Send email to bob@example.com',
    );
    expect(overridden.headline, 'Send email to bob@example.com');
    expect(overridden.payload, '{"x":1}');
  });

  test('knownToolPacks covers all 14 server packs including 0.75.0 packs', () {
    expect(knownToolPacks.length, 14);
    for (final pack in const [
      'mail',
      'vault',
      'fleet',
      'python',
      'custom',
      'routines',
      'browser',
      'social',
    ]) {
      expect(knownToolPacks, contains(pack));
    }
  });

  testWidgets(
      'ApprovalsScreen hides technical details behind collapsible ExpansionTile',
      (tester) async {
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/approvals') {
        return http.Response(
          jsonEncode({
            'approvals': [
              {
                'id': 'ap1',
                'action_id': 'act1',
                'tool': 'mail_send',
                'headline': 'Send email to alice@example.com',
                'summary':
                    'Send email to alice@example.com\nPayload: {"to":"alice@example.com"}',
                'expires_at': '2026-12-08T10:00:00Z',
                'conversation_id': 'dir:main',
              },
            ],
          }),
          200,
        );
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);
    await app.refreshApprovals();

    await tester.pumpWidget(MaterialApp(home: ApprovalsScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.text('Send email to alice@example.com'), findsOneWidget);
    expect(
      find.textContaining('{"to":"alice@example.com"}', findRichText: true),
      findsNothing,
    );
    await tester.tap(find.text('Technical details'));
    await tester.pumpAndSettle();
    expect(
      find.textContaining('{"to":"alice@example.com"}', findRichText: true),
      findsOneWidget,
    );
  });

  testWidgets('BoundariesScreen lists, creates and dry-runs action boundaries',
      (tester) async {
    var createdBody = <String, dynamic>{};
    var dryRunBody = <String, dynamic>{};
    final rules = <Map<String, dynamic>>[
      {
        'id': 'b1',
        'name': 'Confirm prod writes',
        'description': 'Ask before modifying prod.',
        'enabled': true,
        'bot_pattern': '*',
        'tool_pattern': 'custom_*',
        'arg_contains': 'prod',
        'host_pattern': '',
        'action': 'require_approval',
        'hit_count': 2,
      },
    ];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/boundaries' && req.method == 'GET') {
        return http.Response(jsonEncode({'boundaries': rules}), 200);
      }
      if (req.url.path == '/v1/boundaries/dry-run' && req.method == 'POST') {
        dryRunBody = jsonDecode(req.body) as Map<String, dynamic>;
        return http.Response(
          jsonEncode({
            'scanned': 42,
            'matched_count': 1,
            'matches': [
              {
                'audit_id': 9,
                'at': '2026-12-07T08:00:00Z',
                'event': 'tool.call',
                'tool': 'mail_send',
                'preview': 'to=rival@competitor.com',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/boundaries' && req.method == 'POST') {
        createdBody = jsonDecode(req.body) as Map<String, dynamic>;
        final createdObj = <String, dynamic>{
          'id': 'b2',
          ...createdBody,
          'hit_count': 0,
        };
        rules.add(createdObj);
        return http.Response(jsonEncode({'boundary': createdObj}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: BoundariesScreen(app: app)));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('boundary-b1')), findsOneWidget);
    expect(find.text('Confirm prod writes'), findsOneWidget);

    await tester.tap(find.byKey(const Key('add-boundary-btn')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('boundary-name-input')),
      'Block competitor email',
    );
    await tester.tap(find.byKey(const Key('boundary-dry-run-btn')));
    await tester.pumpAndSettle();
    expect(dryRunBody['name'], 'Block competitor email');
    expect(find.byKey(const Key('boundary-dry-run-result')), findsOneWidget);
    expect(
      find.textContaining('Dry-run scanned 42 events: 1 matched.'),
      findsOneWidget,
    );

    await tester.tap(find.byKey(const Key('boundary-save-btn')));
    await tester.pumpAndSettle();
    expect(createdBody['name'], 'Block competitor email');
    expect(find.byKey(const Key('boundary-b2')), findsOneWidget);
  });

  testWidgets('SkillProposalsScreen supports inline edit & approve and dismiss',
      (tester) async {
    var approveBody = <String, dynamic>{};
    var rejectedId = '';
    final items = <Map<String, dynamic>>[
      {
        'id': 'p1',
        'slug': 'weekly_digest',
        'name': 'Weekly Digest',
        'description': 'Draft summary',
        'rationale': 'Done 3 Mondays in a row',
        'body': '# Weekly Digest',
        'status': 'pending',
        'source_bot': 'main',
        'created_at': '2026-12-07T08:00:00Z',
      },
      {
        'id': 'p2',
        'slug': 'temp_cleanup',
        'name': 'Temp Cleanup',
        'description': 'Clear temp files',
        'rationale': '',
        'body': '# Temp',
        'status': 'pending',
        'source_bot': 'main',
        'created_at': '2026-12-07T08:05:00Z',
      },
    ];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/skills/proposals') {
        return http.Response(jsonEncode({'proposals': items}), 200);
      }
      if (req.url.path == '/v1/skills/proposals/p1/approve') {
        approveBody = jsonDecode(req.body) as Map<String, dynamic>;
        final idx = items.indexWhere((e) => e['id'] == 'p1');
        final updated = Map<String, dynamic>.from(items.removeAt(idx));
        updated['status'] = 'approved';
        if (approveBody['description'] != null) {
          updated['description'] = approveBody['description'];
        }
        return http.Response(jsonEncode({'proposal': updated}), 200);
      }
      if (req.url.path == '/v1/skills/proposals/p2/reject') {
        rejectedId = 'p2';
        final idx = items.indexWhere((e) => e['id'] == 'p2');
        final updated = Map<String, dynamic>.from(items.removeAt(idx));
        updated['status'] = 'rejected';
        return http.Response(jsonEncode({'proposal': updated}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: SkillProposalsScreen(app: app)));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('proposal-p1')), findsOneWidget);

    await tester.tap(find.byKey(const Key('proposal-edit-p1')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('proposal-edit-description')),
      'Refined weekly digest description',
    );
    await tester.tap(find.byKey(const Key('proposal-save-approve-btn')));
    await tester.pumpAndSettle();
    expect(approveBody['description'], 'Refined weekly digest description');
    expect(find.byKey(const Key('proposal-p1')), findsNothing);

    await tester.tap(find.byKey(const Key('proposal-reject-p2')));
    await tester.pumpAndSettle();
    expect(rejectedId, 'p2');
    expect(find.byKey(const Key('proposal-p2')), findsNothing);
  });

  testWidgets(
      'AuditScreen filters by category chip and exports CSV via DeviceActions',
      (tester) async {
    String? seenEventQuery;
    final device = _RecordingDevice();
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/audit') {
        seenEventQuery = req.url.queryParameters['event'];
        return http.Response(
          jsonEncode({
            'audit': [
              {
                'id': 11,
                'at': '2026-12-07T09:00:00Z',
                'actor': 'user',
                'event': seenEventQuery == 'boundary.*'
                    ? 'boundary.denied'
                    : 'tool.executed',
                'tool': 'mail_send',
                'details': 'Blocked by competitor rule',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/audit/export.csv') {
        return http.Response(
          'id,at,actor,event,tool,details\n11,2026-12-07T09:00:00Z,user,boundary.denied,mail_send,ok\n',
          200,
          headers: {'content-type': 'text/csv'},
        );
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(
      MaterialApp(home: AuditScreen(app: app, device: device)),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('audit-11')), findsOneWidget);

    await tester.tap(find.byKey(const Key('audit-cat-boundary.*')));
    await tester.pumpAndSettle();
    expect(seenEventQuery, 'boundary.*');
    expect(find.text('boundary.denied'), findsOneWidget);

    await tester.tap(find.byKey(const Key('audit-export-csv')));
    await tester.pumpAndSettle();
    expect(device.sharedFilename, 'serabot-audit.csv');
    expect(
      utf8.decode(device.sharedBytes!),
      contains('boundary.denied'),
    );
  });

  testWidgets(
      'WorkflowsScreen shows auto-paused banner, resets failures and views run history',
      (tester) async {
    Map<String, dynamic>? resetPayload;
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/routines' && req.method == 'GET') {
        return http.Response(
          jsonEncode({
            'routines': [
              {
                'name': 'custom_nightly_sync',
                'kind': 'daily',
                'enabled': false,
                'next_run_at': '2026-12-08T03:00:00Z',
                'config': {
                  'label': 'Nightly Sync',
                  'time': '03:00',
                  'timezone': 'UTC',
                },
                'consecutive_failures': 3,
                'paused_reason': 'Timeout 3x in a row',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/routines/custom_nightly_sync' &&
          req.method == 'PUT') {
        resetPayload = jsonDecode(req.body) as Map<String, dynamic>;
        return http.Response(
          jsonEncode({
            'routine': {
              'name': 'custom_nightly_sync',
              'kind': 'daily',
              'enabled': true,
              'next_run_at': '2026-12-08T03:00:00Z',
              'config': {
                'label': 'Nightly Sync',
                'time': '03:00',
                'timezone': 'UTC',
              },
              'consecutive_failures': 0,
            },
          }),
          200,
        );
      }
      if (req.url.path == '/v1/routines/custom_nightly_sync/runs') {
        return http.Response(
          jsonEncode({
            'runs': [
              {
                'id': 'run1',
                'routine_name': 'custom_nightly_sync',
                'status': 'failed',
                'error': 'Upstream 504 timeout',
                'started_at': '2026-12-07T03:00:00Z',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/monitoring/sources') {
        return http.Response(jsonEncode({'sources': []}), 200);
      }
      if (req.url.path == '/v1/workflows/active') {
        return http.Response(jsonEncode({'workflows': []}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: WorkflowsScreen(app: app)));
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('routine-paused-banner-custom_nightly_sync')),
      findsOneWidget,
    );
    expect(find.textContaining('Paused (3 failures)'), findsOneWidget);

    await tester.tap(find.text('Reset & Resume'));
    await tester.pumpAndSettle();
    expect(resetPayload?['enabled'], isTrue);

    await tester.tap(find.text('History'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Upstream 504 timeout'), findsOneWidget);
  });

  testWidgets(
      'ToolsStudioScreen renders Custom Tools, Python workspace and Custom MCP tabs',
      (tester) async {
    var testedArgs = <String, dynamic>{};
    var installedSpecs = <dynamic>[];
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/custom-tools' && req.method == 'GET') {
        return http.Response(
          jsonEncode({
            'tools': [
              {
                'slug': 'pdf_stamp',
                'name': 'PDF Stamper',
                'description': 'Adds watermark using pypdf',
                'kind': 'python',
                'config': {'script': 'return {"stamped": True}'},
                'parameters_schema': {'type': 'object'},
                'read_only': true,
                'enabled': true,
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/custom-tools/pdf_stamp/test') {
        testedArgs = (jsonDecode(req.body) as Map<String, dynamic>)['args']
            as Map<String, dynamic>;
        return http.Response(
          jsonEncode({'ok': true, 'content': '{"stamped":true}'}),
          200,
        );
      }
      if (req.url.path == '/v1/python/status') {
        return http.Response(
          jsonEncode({
            'enabled': true,
            'ready': true,
            'installing': false,
            'python_version': '3.12.7',
            'wheel_only': true,
            'block_network': true,
            'allow_dynamic_packages': true,
            'default_packages': ['reportlab', 'pypdf'],
            'extra_packages': ['numpy'],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/python/install') {
        installedSpecs =
            (jsonDecode(req.body) as Map<String, dynamic>)['packages'] as List;
        return http.Response(
          jsonEncode({
            'status': {
              'enabled': true,
              'ready': true,
              'installing': false,
              'python_version': '3.12.7',
              'wheel_only': true,
              'block_network': true,
              'allow_dynamic_packages': true,
              'default_packages': ['reportlab', 'pypdf'],
              'extra_packages': ['numpy', 'scipy'],
            },
          }),
          200,
        );
      }
      if (req.url.path == '/v1/marketplace/custom') {
        return http.Response(
          jsonEncode({
            'servers': [
              {
                'slug': 'internal_docs',
                'name': 'Internal Docs MCP',
                'url': 'https://mcp.example.com/sse',
                'auth_header': 'Authorization',
                'auth_scheme': 'Bearer',
                'has_api_key': true,
                'enabled': true,
              },
            ],
          }),
          200,
        );
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: ToolsStudioScreen(app: app)));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('custom-tool-pdf_stamp')), findsOneWidget);

    await tester.tap(find.byKey(const Key('test-custom-tool-pdf_stamp')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('custom-tool-test-run-btn')));
    await tester.pumpAndSettle();
    expect(testedArgs, isEmpty);
    expect(find.text('custom.pdf_stamp result'), findsOneWidget);
    await tester.tap(find.text('Close'));
    await tester.pumpAndSettle();

    await tester.tap(find.text('Python'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('python-status-card')), findsOneWidget);
    expect(find.textContaining('3.12.7'), findsOneWidget);
    await tester.enterText(
      find.byKey(const Key('python-packages-input')),
      'scipy',
    );
    await tester.tap(find.byKey(const Key('python-install-btn')));
    await tester.pumpAndSettle();
    expect(installedSpecs, ['scipy']);

    await tester.tap(find.text('Custom MCP'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('custom-mcp-internal_docs')), findsOneWidget);
  });

  testWidgets('BotSettingsScreen edits strict_tools and 14 tool packs',
      (tester) async {
    Map<String, dynamic>? savedPatch;
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/bots/main' && req.method == 'GET') {
        return http.Response(
          jsonEncode({
            'id': 'main',
            'display_name': 'Sera',
            'description': 'Primary',
            'instructions': 'Helpful',
            'tools': ['memory_save'],
            'skills': [],
            'packs': ['mail'],
            'strict_tools': false,
            'enabled': true,
          }),
          200,
        );
      }
      if (req.url.path == '/v1/bots/main' && req.method == 'PUT') {
        savedPatch = jsonDecode(req.body) as Map<String, dynamic>;
        return http.Response(jsonEncode({'ok': true}), 200);
      }
      if (req.url.path == '/v1/bots') {
        return http.Response(jsonEncode({'bots': []}), 200);
      }
      if (req.url.path == '/v1/skills') {
        return http.Response(jsonEncode({'skills': []}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(
      MaterialApp(
        home: BotSettingsScreen(
          app: app,
          botId: 'main',
          device: _RecordingDevice(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final scrollable = find.byType(Scrollable).first;
    final strictTile = find.byKey(const Key('bot-strict-tools'));
    await tester.scrollUntilVisible(strictTile, 200, scrollable: scrollable);
    await tester.tap(strictTile);
    await tester.pumpAndSettle();

    final pythonPack = find.byKey(const Key('bot-pack-python'));
    await tester.scrollUntilVisible(pythonPack, 200, scrollable: scrollable);
    await tester.tap(pythonPack);
    await tester.pumpAndSettle();

    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(savedPatch?['strict_tools'], isTrue);
    expect(savedPatch?['packs'], containsAll(['mail', 'python']));
  });

  testWidgets(
      'TodayScreen aggregates /v1/overview, resumes paused routine and tolerates 404; QuickJump & ChatsScreen wire navigation',
      (tester) async {
    var returnOverview404 = false;
    var resumedRoutine = '';
    final device = _RecordingDevice();
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/overview') {
        if (returnOverview404) {
          return http.Response('Not Found', 404);
        }
        return http.Response(
          jsonEncode({
            'pending_approvals': 1,
            'paused_routines': [
              {
                'name': 'brief-bot',
                'consecutive_failures': 3,
                'paused_reason': 'Auth expired',
              },
            ],
            'pending_skill_proposals': 2,
            'active_boundaries': 4,
            'boundary_hits': 7,
            'custom_tools_enabled': 3,
            'python_ready': true,
          }),
          200,
        );
      }
      if (req.url.path == '/v1/approvals') {
        return http.Response(
          jsonEncode({
            'approvals': [
              {
                'id': 'a1',
                'action_id': 'act1',
                'tool': 'mail_send',
                'headline': 'Send invoice to billing@example.com',
                'summary': 'Send invoice\nPayload: {"to":"billing@example.com"}',
                'expires_at': '2026-12-08T10:00:00Z',
                'conversation_id': 'dir:main',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/routines/brief-bot' && req.method == 'PUT') {
        resumedRoutine = 'brief-bot';
        return http.Response(
          jsonEncode({
            'routine': {
              'name': 'brief-bot',
              'enabled': true,
              'next_run_at': '',
            },
          }),
          200,
        );
      }
      if (req.url.path == '/v1/chats') {
        return http.Response(jsonEncode({'conversations': []}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);
    await app.refreshApprovals();

    await tester.pumpWidget(
      MaterialApp(home: TodayScreen(app: app, device: device)),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('today-tile-paused')), findsOneWidget);
    expect(find.byKey(const Key('today-tile-proposals')), findsOneWidget);
    expect(find.byKey(const Key('today-tile-boundaries')), findsOneWidget);
    expect(find.text('Send invoice to billing@example.com'), findsOneWidget);

    await tester.tap(find.text('Reset & Resume'));
    await tester.pumpAndSettle();
    expect(resumedRoutine, 'brief-bot');

    // Graceful 404 fallback for older servers
    returnOverview404 = true;
    await tester.pumpWidget(
      MaterialApp(home: TodayScreen(app: app, device: device)),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('today-tile-paused')), findsOneWidget);

    // QuickJump exposes all new parity screens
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
    await tester.enterText(
      find.byKey(const Key('quick-jump-field')),
      'boundary',
    );
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('quick-jump-screen-boundaries')),
      findsOneWidget,
    );

    // ChatsScreen mounts open-today action button cleanly
    await tester.pumpWidget(
      MaterialApp(
        home: ChatsScreen(app: app, device: device),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('open-today')), findsOneWidget);
  });
}
