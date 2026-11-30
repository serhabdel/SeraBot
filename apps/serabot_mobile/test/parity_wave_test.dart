import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/abilities.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/device.dart';
import 'package:serabot_mobile/mail_models.dart';
import 'package:serabot_mobile/quick_jump.dart';
import 'package:serabot_mobile/screens/alerts_screen.dart';
import 'package:serabot_mobile/screens/approvals_screen.dart';
import 'package:serabot_mobile/screens/bots_screen.dart';
import 'package:serabot_mobile/screens/browser_screen.dart';
import 'package:serabot_mobile/screens/jobs_screen.dart';
import 'package:serabot_mobile/screens/trace_sheet.dart';
import 'package:serabot_mobile/screens/workflows_screen.dart';
import 'package:serabot_mobile/theme.dart';

class _StubDevice extends DeviceActions {
  @override
  Future<List<PickedFile>> pickFiles({bool imagesOnly = false}) async => const [];
  @override
  Future<PickedFile?> pickAnyFile({int maxBytes = 25 * 1024 * 1024}) async => null;
  @override
  Future<bool> startRecording() async => false;
  @override
  Future<RecordedAudio?> stopRecording() async => null;
  @override
  Future<void> cancelRecording() async {}
  @override
  Future<void> shareFile(String filename, List<int> bytes) async {}
}

final _tinyPng = base64Decode(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
);

ApiClient _makeClient(Future<http.Response> Function(http.Request) handler) {
  return ApiClient.connect(
    'https://example.com',
    'z' * 43,
    httpClient: MockClient(handler),
  );
}

void main() {
  test('abilities.dart includes synced 0.74.38-0.74.43 tools and WhatsApp', () {
    final allTools = abilities.expand((a) => a.tools).toSet();
    for (final expected in [
      'browser_mouse',
      'browser_drag',
      'browser_select_text',
      'browser_copy',
      'browser_dialog',
      'browser_account_status',
      'pptx_read',
      'pdf_read',
      'pdf_split',
      'pdf_stamp',
      'pdf_forms',
      'pdf_build',
      'onedrive_download',
      'onedrive_search',
      'onedrive_recent',
      'onedrive_info',
      'whatsapp_phone_info',
      'whatsapp_send_message',
    ]) {
      expect(allTools, contains(expected));
    }
  });

  test('validateMailConnect allows blank password when isUpdate is true', () {
    const req = MailConnectRequest(
      smtpHost: 'smtp.hostinger.com',
      smtpPort: 587,
      smtpSecurity: MailSecurity.startTls,
      username: 'me@example.com',
      password: '',
      imapHost: 'imap.hostinger.com',
      imapPort: 993,
      imapSecurity: MailSecurity.ssl,
    );
    expect(validateMailConnect(req), isNotNull);
    expect(validateMailConnect(req, isUpdate: true), isNull);
  });

  testWidgets('ApprovalsScreen renders pending approvals and decides', (tester) async {
    var decided = '';
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/approvals') {
        return http.Response(
          jsonEncode({
            'approvals': [
              {
                'id': 'ap1',
                'action_id': 'act1',
                'tool': 'mail_send',
                'summary': 'Send email to alice@example.com',
                'expires_at': '2026-12-01T10:00:00Z',
                'conversation_id': 'dir:main',
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/approvals/ap1/decide') {
        decided = jsonDecode(req.body)['decision'] as String;
        return http.Response(jsonEncode({'ok': true}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);
    await app.refreshApprovals();

    await tester.pumpWidget(
      MaterialApp(home: ApprovalsScreen(app: app)),
    );
    await tester.pumpAndSettle();
    expect(find.text('Send email to alice@example.com'), findsOneWidget);
    await tester.tap(find.text('Approve once'));
    await tester.pumpAndSettle();
    expect(decided, 'once');
  });

  testWidgets('AlertsScreen renders channel settings and brief preview', (tester) async {
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/alerts') {
        return http.Response(
          jsonEncode({
            'channel': 'telegram',
            'telegram_linked': true,
            'whatsapp_chats': [],
            'quiet_hours_start': 22,
            'quiet_hours_end': 7,
          }),
          200,
        );
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: AlertsScreen(app: app)));
    await tester.pumpAndSettle();
    expect(find.text('Alerts and delivery'), findsOneWidget);
  });

  testWidgets('JobsScreen renders sources and applications', (tester) async {
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/jobs/profile') {
        return http.Response(jsonEncode({'roles': ['Rust Engineer']}), 200);
      }
      if (req.url.path == '/v1/jobs/sources') {
        return http.Response(
          jsonEncode({
            'sources': [
              {'id': 's1', 'name': 'Rekrute', 'url': 'https://rekrute.com', 'enabled': true},
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/jobs/applications') {
        return http.Response(
          jsonEncode({
            'applications': [
              {'id': 'app1', 'company': 'Acme', 'role': 'Backend', 'status': 'applied'},
            ],
          }),
          200,
        );
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: JobsScreen(app: app)));
    await tester.pumpAndSettle();
    expect(find.text('Job search'), findsOneWidget);
  });

  testWidgets('WorkflowsScreen renders routines and source health', (tester) async {
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/routines') {
        return http.Response(
          jsonEncode({
            'routines': [
              {
                'id': 'r1',
                'name': 'Morning Brief',
                'kind': 'cron',
                'schedule': '0 8 * * *',
                'enabled': true,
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
    expect(find.text('Workflows'), findsOneWidget);
    expect(find.text('Morning Brief'), findsOneWidget);
  });

  testWidgets('TraceSheet renders conversation traces', (tester) async {
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/traces') {
        return http.Response(
          jsonEncode({
            'conversation_id': 'dir:main',
            'traces': [
              {
                'id': 1,
                'at': '2026-11-30T10:00:00Z',
                'event': 'tool.call',
                'tool': 'memory_search',
              },
            ],
          }),
          200,
        );
      }
      return http.Response('{}', 200);
    });

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Builder(
            builder: (ctx) => TextButton(
              onPressed: () => showConversationTraceSheet(
                ctx,
                client: api,
                conversationId: 'dir:main',
                title: 'Main',
              ),
              child: const Text('Open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Open'));
    await tester.pumpAndSettle();
    expect(find.textContaining('memory_search'), findsOneWidget);
  });

  testWidgets('BotSettingsScreen loads bot detail and abilities', (tester) async {
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/bots/main') {
        return http.Response(
          jsonEncode({
            'id': 'main',
            'display_name': 'Sera',
            'description': 'Primary assistant',
            'instructions': 'Be helpful.',
            'tools': ['memory_save'],
            'skills': [],
            'enabled': true,
          }),
          200,
        );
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
          device: _StubDevice(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Sera'), findsWidgets);
  });

  testWidgets('BrowserScreen renders session, screenshot fallback, and takeover', (tester) async {
    var takeoverCalled = false;
    final api = _makeClient((req) async {
      if (req.url.path == '/v1/browser/sessions') {
        return http.Response(
          jsonEncode({
            'sessions': [
              {
                'id': 'sess1',
                'title': 'Example',
                'url': 'https://example.com',
                'control': 'bot',
                'tabs': [
                  {'id': 't1', 'title': 'Example', 'url': 'https://example.com', 'active': true},
                ],
                'viewport_width': 1280,
                'viewport_height': 800,
              },
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/browser/social/status') {
        return http.Response(
          jsonEncode({
            'accounts': [
              {'platform': 'linkedin', 'label': 'LinkedIn', 'signed_in': false},
            ],
          }),
          200,
        );
      }
      if (req.url.path == '/v1/browser/sessions/sess1/screenshot') {
        return http.Response.bytes(_tinyPng, 200);
      }
      if (req.url.path == '/v1/browser/sessions/sess1/takeover') {
        takeoverCalled = true;
        return http.Response(jsonEncode({'ok': true}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: BrowserScreen(app: app)));
    await tester.pumpAndSettle();
    expect(find.text('Browser Live View'), findsOneWidget);
    expect(find.text('LinkedIn'), findsOneWidget);
    expect(find.byKey(const Key('browser-live-viewport')), findsOneWidget);
    await tester.tap(find.byKey(const Key('browser-takeover-button')));
    await tester.pumpAndSettle();
    expect(takeoverCalled, isTrue);
  });

  testWidgets('QuickJumpSheet exposes Quick Actions including Browser Live View', (tester) async {
    final api = _makeClient((req) async => http.Response('{}', 200));
    final app = AppState(api);
    addTearDown(app.dispose);
    final theme = ThemeController();

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: QuickJumpSheet(
            app: app,
            device: _StubDevice(),
            theme: theme,
            onSelectTab: (_) {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const Key('quick-jump-field')), 'action');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('quick-jump-action-new-chat')), findsOneWidget);
    expect(find.byKey(const Key('quick-jump-action-compose-mail')), findsOneWidget);
    expect(find.byKey(const Key('quick-jump-action-browser')), findsOneWidget);
    expect(find.byKey(const Key('quick-jump-action-theme')), findsOneWidget);
    expect(find.byKey(const Key('quick-jump-action-reconnect')), findsOneWidget);
  });
}
