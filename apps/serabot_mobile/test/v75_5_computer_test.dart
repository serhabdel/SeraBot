import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/chat_models.dart';
import 'package:serabot_mobile/computer_models.dart';
import 'package:serabot_mobile/models.dart';
import 'package:serabot_mobile/screens/approvals_screen.dart';
import 'package:serabot_mobile/screens/bot_catalog_screen.dart';
import 'package:serabot_mobile/screens/computer_cards.dart';
import 'package:serabot_mobile/screens/health_cards.dart';
import 'package:serabot_mobile/theme.dart';

http.Response _json(Object body, [int status = 200]) => http.Response(
  jsonEncode(body),
  status,
  headers: {'content-type': 'application/json; charset=utf-8'},
);

ApiClient _client(FutureOr<http.Response> Function(http.Request) handler) =>
    ApiClient.connect(
      'https://example.com',
      'w' * 43,
      getRetryDelays: const [],
      httpClient: MockClient((r) async => handler(r)),
    );

Map<String, dynamic> _session({String mode = 'control', int secs = 90}) => {
  'computer': {
    'bot': 'main',
    'mode': mode,
    'state': 'ready',
    'expires_in_secs': secs,
  },
};

ApprovalItem _pc(Object action, {String? payload}) => ApprovalItem(
  id: 'a1',
  actionId: 'x1',
  tool: 'pc_act',
  summary:
      'main wants to act on your PC.\nPayload: '
      '${payload ?? jsonEncode({'action': action})}',
  expiresAt: '2026-12-23T12:00:00Z',
  riskTier: 'critical',
);

Widget _host(Widget child, {Brightness brightness = Brightness.light}) =>
    MaterialApp(
      theme: buildTheme(brightness),
      builder: (context, app) => MediaQuery(
        data: MediaQuery.of(
          context,
        ).copyWith(textScaler: const TextScaler.linear(2)),
        child: app!,
      ),
      home: Scaffold(body: ListView(children: [child])),
    );

void _phone(WidgetTester tester) {
  tester.view.physicalSize = const Size(360, 800);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
}

void main() {
  final now = DateTime(2026, 12, 23, 12);

  test('older servers and ended sessions read as no session', () {
    expect(ComputerSession.fromStatus({'roots': []}, now), isNull);
    expect(ComputerSession.fromStatus({'computer': null}, now), isNull);
    expect(ComputerSession.fromStatus(_session(secs: 0), now), isNull);
    final s = ComputerSession.fromStatus(_session(mode: 'view'), now)!;
    expect(s.viewOnly, isTrue);
    expect(countdownLabel(s.remaining(now)), '1:30');
    expect(
      ComputerSession.fromStatus(_session(secs: 999999), now)!.remaining(now),
      const Duration(minutes: 30),
    );
  });

  test('a 404 from the status route hides the session', () async {
    final client = _client((_) => _json({'error': 'not found'}, 404));
    expect(await client.computerSession(), isNull);
  });

  test('pc_act actions are described in plain words', () {
    String title(Object a) => describePcAction(_pc(a)).title;
    expect(
      title({
        'click': {'x': 0.5, 'y': 0.25, 'button': 'right', 'count': 2},
      }),
      'Right click, 2 times at 50% across, 25% down',
    );
    expect(
      title({
        'key': ['Ctrl', 'S'],
      }),
      'Press Ctrl + S',
    );
    expect(
      title({
        'drag': {
          'from': {'x': 0.1, 'y': 0.1},
          'to': {'x': 0.2, 'y': 0.2},
        },
      }),
      'Drag from 10% across, 10% down to 20% across, 20% down',
    );
    expect(title({'wait': {'ms': 500}}), 'Wait 0.5 seconds');
    expect(title({'open_url': 'x'}), 'This action could not be read');

    final typed = describePcAction(_pc({'text': 'hi\u202E\nbye'}));
    expect(typed.text, 'hi[U+202E]\nbye');
    expect(typed.note, contains('Enter'));
  });

  test('cut and withheld payloads say so', () {
    final cut = describePcAction(
      _pc(0, payload: '{"action":{"text":"long letter \\u00'),
    );
    expect(cut.text, startsWith('long letter'));
    expect(cut.note, contains('Only the start'));
    final withheld = describePcAction(
      ApprovalItem(
        id: 'a',
        actionId: 'b',
        tool: 'pc_act',
        summary: 'main wants to act.\nPayload withheld by content policy',
        expiresAt: '',
      ),
    );
    expect(withheld.title, 'The action details are hidden');
    expect(offersAlwaysAllow(_pc(0)), isFalse);
  });

  testWidgets('the card stops the session and says so', (tester) async {
    _phone(tester);
    final gate = Completer<http.Response>();
    final app = AppState(
      _client(
        (r) => r.method == 'POST' ? gate.future : _json(_session()),
      ),
      now: () => now,
    );
    await tester.pumpWidget(_host(ComputerSessionCard(app: app)));
    expect(find.byKey(const Key('computer-card')), findsNothing);
    await app.refreshComputer();
    await tester.pump();
    expect(find.text('main · Can control'), findsOneWidget);
    expect(find.text('1:30 left'), findsOneWidget);
    final stop = find.byKey(const Key('computer-stop'));
    expect(tester.getSize(stop).height, greaterThanOrEqualTo(48));
    await tester.ensureVisible(stop);
    await tester.tap(stop);
    await tester.pump();
    expect(find.text('Stopping…'), findsOneWidget);
    gate.complete(_json({'stopped': true}));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('computer-card')), findsNothing);
    expect(find.text('Computer control stopped.'), findsOneWidget);
    expect(tester.takeException(), isNull);
    app.dispose();
  });

  testWidgets('a failed stop keeps the card and explains', (tester) async {
    _phone(tester);
    final app = AppState(
      _client((r) {
        if (r.method == 'POST') {
          throw http.ClientException('offline');
        }
        return _json(_session(mode: 'view'));
      }),
      now: () => now,
    );
    await app.refreshComputer();
    await tester.pumpWidget(
      _host(ComputerSessionCard(app: app), brightness: Brightness.dark),
    );
    final stop = find.byKey(const Key('computer-stop'));
    await tester.ensureVisible(stop);
    await tester.tap(stop);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('computer-stop-error')), findsOneWidget);
    expect(find.textContaining('press Esc twice'), findsOneWidget);
    expect(find.text('main · View only'), findsOneWidget);
    expect(tester.takeException(), isNull);
    app.dispose();
  });

  testWidgets('the card goes when the countdown ends', (tester) async {
    var clock = now;
    var live = true;
    final app = AppState(
      _client((_) => _json(live ? _session(secs: 2) : {'computer': null})),
      now: () => clock,
    );
    await app.refreshComputer();
    await tester.pumpWidget(_host(ComputerSessionCard(app: app)));
    live = false;
    clock = now.add(const Duration(seconds: 3));
    await tester.pump(const Duration(seconds: 1));
    await tester.pumpAndSettle();
    expect(app.computer, isNull);
    app.dispose();
  });

  test('a computer.session event reads the status again', () async {
    var reads = 0;
    final app = AppState(
      _client((_) {
        reads++;
        return _json(_session());
      }),
    );
    app.handleEvent(const ServerEvent(1, 'computer.session', {}));
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(reads, 1);
    expect(app.computer?.bot, 'main');
    app.dispose();
  });

  testWidgets('pc_act approval shows the text and no always allow', (
    tester,
  ) async {
    _phone(tester);
    final item = _pc({'text': 'Dear team'});
    final app = AppState(
      _client((r) {
        if (r.url.path == '/v1/approvals') {
          return _json({
            'approvals': [
              {
                'id': item.id,
                'action_id': item.actionId,
                'tool': item.tool,
                'summary': item.summary,
                'expires_at': item.expiresAt,
                'risk_tier': 'critical',
              },
            ],
          });
        }
        return _json({'grants': []});
      }),
    );
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTheme(Brightness.light),
        home: ApprovalsScreen(app: app),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Control your PC'), findsOneWidget);
    expect(find.text('Critical'), findsOneWidget);
    expect(find.text('Dear team'), findsOneWidget);
    expect(find.text('Always allow'), findsNothing);
    expect(tester.takeException(), isNull);
    app.dispose();
  });

  testWidgets('storage health is hidden from members', (tester) async {
    await tester.pumpWidget(
      _host(
        StorageHealthCard(
          client: _client((_) => _json({'error': 'no'}, 403)),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Storage health'), findsNothing);
  });

  testWidgets('storage health shows a failed restore', (tester) async {
    _phone(tester);
    await tester.pumpWidget(
      _host(
        StorageHealthCard(
          client: _client(
            (_) => _json({
              'size_bytes': 2097152,
              'wal_frames': 3,
              'journal_mode': 'wal',
              'last_backup_ok': true,
              'last_restore_ok': false,
            }),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Database 2.0 MB (wal)'), findsOneWidget);
    expect(find.textContaining('test restore failed'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('bot health: error with retry, then empty', (tester) async {
    var fail = true;
    await tester.pumpWidget(
      _host(
        BotHealthCard(
          days: 7,
          client: _client((_) {
            if (fail) {
              throw http.ClientException('offline');
            }
            return _json({'bots': []});
          }),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Retry'), findsOneWidget);
    fail = false;
    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(find.text('No bot turns in this period.'), findsOneWidget);
  });

  testWidgets('bot health lists a bot that needs attention', (tester) async {
    _phone(tester);
    await tester.pumpWidget(
      _host(
        BotHealthCard(
          days: 30,
          client: _client(
            (_) => _json({
              'bots': [
                {
                  'bot': 'researcher',
                  'turns': 6,
                  'success_percent': 40.0,
                  'avg_ms': 2400,
                  'top_failing_tools': [
                    {'tool': 'fetch_url', 'failures': 4},
                  ],
                  'needs_attention': true,
                  'reason': 'fetch_url failed 4 times',
                },
              ],
            }),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Needs attention'), findsOneWidget);
    expect(find.text('Most failures: fetch_url (4)'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the catalog adds a bot', (tester) async {
    _phone(tester);
    var installed = false;
    final app = AppState(
      _client((r) {
        if (r.method == 'POST') {
          expect(r.url.path, '/v1/bots/catalog/coach/install');
          installed = true;
          return _json({'bot': {}});
        }
        if (r.url.path == '/v1/bots/catalog') {
          return _json({
            'bots': [
              {
                'id': 'coach',
                'title': 'Coach',
                'installed': installed,
                'enabled': installed,
              },
            ],
          });
        }
        return _json({'bots': []});
      }),
    );
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTheme(Brightness.dark),
        home: BotCatalogScreen(app: app),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add'));
    await tester.pumpAndSettle();
    expect(find.text('On your team'), findsOneWidget);
    expect(find.text('Coach was added to your bots.'), findsOneWidget);
    app.dispose();
  });
}
