import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/screens/triage_screen.dart';

final _token = 'w' * 43;

http.Response _json(Object body) => http.Response(
  jsonEncode(body),
  200,
  headers: {'content-type': 'application/json'},
);

AppState _app(Future<http.Response> Function(http.Request) handler) {
  final client = ApiClient.connect(
    'https://example.com',
    _token,
    getRetryDelays: const [],
    httpClient: MockClient(handler),
  );
  return AppState(client);
}

Map<String, dynamic> _feedBody(List<Map<String, dynamic>> items) => {
  'items': items,
  'counts': {
    'critical': items.where((i) => i['urgency'] == 'critical').length,
    'elevated': items.where((i) => i['urgency'] == 'elevated').length,
    'standard': items.where((i) => i['urgency'] == 'standard').length,
  },
  'total': items.length,
};

Map<String, dynamic> _item(
  String id,
  String urgency,
  String channel,
  String subject,
) => {
  'id': id,
  'channel': channel,
  'source_id': 'src-$id',
  'subject': subject,
  'snippet': 'snippet for $id',
  'urgency': urgency,
  'status': 'open',
  'due_at': null,
  'created_at': 1,
};

/// Routes the two GETs the screen issues on load; [onPost] observes mutations.
AppState _triageApp(
  List<Map<String, dynamic>> items, {
  List<Map<String, dynamic>> trackers = const [],
  void Function(http.Request)? onPost,
}) {
  return _app((request) async {
    if (request.method == 'POST') {
      onPost?.call(request);
      return _json({
        'item': _item('i1', 'critical', 'mail', 'Hello'),
      });
    }
    switch (request.url.path) {
      case '/v1/triage':
        return _json(_feedBody(items));
      case '/v1/triage/trackers':
        return _json({'trackers': trackers, 'total': trackers.length});
      default:
        return http.Response('not found', 404);
    }
  });
}

void main() {
  testWidgets('triage screen renders urgency badges, counts and actions', (
    tester,
  ) async {
    final app = _triageApp([
      _item('i1', 'critical', 'mail', 'Urgent mail'),
      _item('i2', 'elevated', 'whatsapp', 'Wa thread'),
      _item('i3', 'standard', 'telegram', 'Tg note'),
    ]);
    await tester.pumpWidget(MaterialApp(home: TriageScreen(app: app)));
    await tester.pumpAndSettle();

    // Count chips reflect the feed counts.
    expect(find.text('Critical: 1'), findsOneWidget);
    expect(find.text('Elevated: 1'), findsOneWidget);
    expect(find.text('Standard: 1'), findsOneWidget);

    // Each item card shows its subject, channel badge and urgency badge.
    expect(find.text('Urgent mail'), findsOneWidget);
    expect(find.text('Wa thread'), findsOneWidget);
    expect(find.text('Tg note'), findsOneWidget);
    expect(find.text('Mail'), findsOneWidget);
    expect(find.text('WhatsApp'), findsOneWidget);
    expect(find.text('Telegram'), findsOneWidget);
    expect(find.text('Critical'), findsOneWidget);
    expect(find.text('Elevated'), findsOneWidget);
    expect(find.text('Standard'), findsOneWidget);

    // Snooze / Archive actions are present per item.
    expect(find.byKey(const Key('triage-snooze-i1')), findsOneWidget);
    expect(find.byKey(const Key('triage-archive-i1')), findsOneWidget);
  });

  testWidgets('triage screen shows empty state when there is nothing', (
    tester,
  ) async {
    final app = _triageApp(const []);
    await tester.pumpWidget(MaterialApp(home: TriageScreen(app: app)));
    await tester.pumpAndSettle();

    expect(
      find.text('Inbox zero — nothing needs triage right now.'),
      findsOneWidget,
    );
    expect(find.text('Critical: 0'), findsOneWidget);
  });

  testWidgets('snooze posts to the server and refreshes the feed', (
    tester,
  ) async {
    String? postedPath;
    String? postedBody;
    final app = _triageApp(
      [_item('i1', 'critical', 'mail', 'Urgent mail')],
      onPost: (request) {
        postedPath = request.url.path;
        postedBody = request.body;
      },
    );
    await tester.pumpWidget(MaterialApp(home: TriageScreen(app: app)));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('triage-snooze-i1')));
    await tester.pumpAndSettle();

    expect(postedPath, '/v1/triage/i1/snooze');
    expect(postedBody, contains('duration_seconds'));
  });
}
