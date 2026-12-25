import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/integrity_models.dart';
import 'package:serabot_mobile/screens/integrity_sheet.dart';
import 'package:serabot_mobile/theme.dart';

http.Response _json(Object body, [int status = 200]) => http.Response(
      jsonEncode(body),
      status,
      headers: {'content-type': 'application/json; charset=utf-8'},
    );

ApiClient _client(Future<http.Response> Function(http.Request) handler) =>
    ApiClient.connect(
      'https://example.com',
      'w' * 43,
      getRetryDelays: const [],
      httpClient: MockClient(handler),
    );

Map<String, dynamic> _pin(
  String id,
  String status, {
  String tool = 'search',
  String schemaHash = 'aaaabbbbccccddddeeeeffff00001111',
  String lastHash = 'aaaabbbbccccddddeeeeffff00001111',
  Object? schemaJson,
  Object? lastSchemaJson,
}) {
  final map = <String, dynamic>{
    'id': id,
    'server_url': 'https://mcp.example.com/server',
    'tool_name': tool,
    'schema_sha256': schemaHash,
    'last_schema_sha256': lastHash,
    'status': status,
    'pinned_at': '2026-12-20T09:00:00Z',
    'last_seen_at': '2026-12-23T12:00:00Z',
  };
  if (schemaJson != null) map['schema_json'] = schemaJson;
  if (lastSchemaJson != null) map['last_schema_json'] = lastSchemaJson;
  return map;
}

Widget _host(Widget child) => MaterialApp(
      theme: buildTheme(Brightness.light),
      home: Scaffold(body: child),
    );

void main() {
  group('IntegrityPin model', () {
    test('parses a full pin', () {
      final p = IntegrityPin.fromJson(
        _pin(
          'p1',
          'changed',
          lastHash: 'ffff0000aaaa9999bbbb8888cccc7777',
          schemaJson: {'type': 'object'},
        ),
      );
      expect(p.id, 'p1');
      expect(p.serverUrl, 'https://mcp.example.com/server');
      expect(p.toolName, 'search');
      expect(p.status, 'changed');
      expect(p.isChanged, isTrue);
      expect(p.isBlocked, isFalse);
      expect(p.schemasDiffer, isTrue);
      expect(p.schemaJson, contains('"type"'));
      expect(p.pinnedAt, '2026-12-20T09:00:00Z');
    });

    test('defaults and unknown status are tolerated', () {
      final p = IntegrityPin.fromJson(const {});
      expect(p.id, '');
      expect(p.status, 'pinned');
      expect(p.schemasDiffer, isFalse);
      final weird = IntegrityPin.fromJson({'id': 'p9', 'status': 'quarantined'});
      expect(weird.status, 'quarantined');
      expect(weird.isChanged, isFalse);
      expect(weird.isBlocked, isFalse);
    });

    test('parseIntegrityPins rejects malformed shapes', () {
      expect(() => parseIntegrityPins(const {}, 'pins'), throwsFormatException);
      expect(
        () => parseIntegrityPins(const {'pins': 'nope'}, 'pins'),
        throwsFormatException,
      );
      expect(
        () => parseIntegrityPins(const {'pins': [1, 2]}, 'pins'),
        throwsFormatException,
      );
      final pins = parseIntegrityPins(
        {
          'pins': [_pin('p1', 'pinned'), _pin('p2', 'blocked')],
        },
        'pins',
      );
      expect(pins.length, 2);
      expect(pins[1].isBlocked, isTrue);
    });
  });

  group('ApiClient integrity routes', () {
    test('GET /v1/marketplace/integrity parses pins', () async {
      String? path;
      final client = _client((request) async {
        path = request.url.path;
        return _json({
          'pins': [_pin('p1', 'pinned')],
        });
      });
      final pins = await client.marketplaceIntegrity();
      expect(path, '/v1/marketplace/integrity');
      expect(pins, isNotNull);
      expect(pins!.single.id, 'p1');
    });

    test('a 404 reads as unsupported (null)', () async {
      final client = _client((_) async => _json({'error': 'not found'}, 404));
      expect(await client.marketplaceIntegrity(), isNull);
      expect(await client.marketplaceIntegrityChanges(), isNull);
    });

    test('GET /v1/marketplace/integrity/changes parses changes', () async {
      String? path;
      final client = _client((request) async {
        path = request.url.path;
        return _json({
          'changes': [_pin('p2', 'changed')],
        });
      });
      final pins = await client.marketplaceIntegrityChanges();
      expect(path, '/v1/marketplace/integrity/changes');
      expect(pins!.single.status, 'changed');
    });

    test('accept/block/unblock POST to the pin routes', () async {
      final posts = <String>[];
      final client = _client((request) async {
        posts.add('${request.method} ${request.url.path}');
        return _json(const {});
      });
      await client.acceptIntegrityChange('p1');
      await client.blockIntegrityPin('p2');
      await client.unblockIntegrityPin('p3');
      expect(posts, [
        'POST /v1/marketplace/integrity/p1/accept',
        'POST /v1/marketplace/integrity/p2/block',
        'POST /v1/marketplace/integrity/p3/unblock',
      ]);
    });

    test('a malformed pin list is an invalid-response error', () async {
      final client = _client((_) async => _json({'pins': 'nope'}));
      await expectLater(
        client.marketplaceIntegrity(),
        throwsA(
          isA<ApiException>().having(
            (e) => e.kind,
            'kind',
            ApiErrorKind.invalidResponse,
          ),
        ),
      );
    });
  });

  group('IntegrityStatusBadge', () {
    BoxDecoration badgeDecoration(WidgetTester tester) {
      final container = tester.widget<Container>(
        find
            .descendant(
              of: find.byKey(const Key('badge')),
              matching: find.byType(Container),
            )
            .first,
      );
      return container.decoration! as BoxDecoration;
    }

    testWidgets('pinned shows a green Pinned badge', (tester) async {
      await tester.pumpWidget(
        _host(
          const Row(
            children: [
              IntegrityStatusBadge(key: Key('badge'), status: 'pinned'),
            ],
          ),
        ),
      );
      expect(find.text('Pinned'), findsOneWidget);
      expect(badgeDecoration(tester).color, const Color(0xFFC8E6C9));
    });

    testWidgets('changed shows a yellow Changed badge', (tester) async {
      await tester.pumpWidget(
        _host(
          const Row(
            children: [
              IntegrityStatusBadge(key: Key('badge'), status: 'changed'),
            ],
          ),
        ),
      );
      expect(find.text('Changed'), findsOneWidget);
      expect(badgeDecoration(tester).color, const Color(0xFFFFF3C4));
    });

    testWidgets('blocked shows a red Blocked badge', (tester) async {
      await tester.pumpWidget(
        _host(
          const Row(
            children: [
              IntegrityStatusBadge(key: Key('badge'), status: 'blocked'),
            ],
          ),
        ),
      );
      expect(find.text('Blocked'), findsOneWidget);
      final scheme = buildTheme(Brightness.light).colorScheme;
      expect(badgeDecoration(tester).color, scheme.errorContainer);
    });

    testWidgets('removed shows a neutral Removed badge', (tester) async {
      await tester.pumpWidget(
        _host(
          const Row(
            children: [
              IntegrityStatusBadge(key: Key('badge'), status: 'removed'),
            ],
          ),
        ),
      );
      expect(find.text('Removed'), findsOneWidget);
    });

    testWidgets('an unknown status renders neutral with its raw label', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          const Row(
            children: [
              IntegrityStatusBadge(key: Key('badge'), status: 'quarantined'),
            ],
          ),
        ),
      );
      expect(find.text('quarantined'), findsOneWidget);
    });
  });

  group('SchemaDiffSheet', () {
    testWidgets('shows tabbed pinned vs last-seen schema JSON', (tester) async {
      final pin = IntegrityPin.fromJson(
        _pin(
          'p1',
          'changed',
          lastHash: 'ffff0000aaaa9999bbbb8888cccc7777',
          schemaJson: {
            'type': 'object',
            'properties': {
              'q': {'type': 'string'},
            },
          },
          lastSchemaJson: {
            'type': 'object',
            'properties': {
              'q': {'type': 'integer'},
            },
          },
        ),
      );
      await tester.pumpWidget(_host(SchemaDiffSheet(pin: pin)));

      expect(find.text('Pinned schema'), findsOneWidget);
      expect(find.text('Last seen schema'), findsOneWidget);
      expect(find.text('search'), findsOneWidget);
      expect(find.textContaining('"type": "string"'), findsOneWidget);

      await tester.tap(find.text('Last seen schema'));
      await tester.pumpAndSettle();
      expect(find.textContaining('"type": "integer"'), findsOneWidget);
    });

    testWidgets('showSchemaDiffSheet opens a modal bottom sheet', (
      tester,
    ) async {
      final pin = IntegrityPin.fromJson(_pin('p1', 'changed'));
      await tester.pumpWidget(
        MaterialApp(
          theme: buildTheme(Brightness.light),
          home: Scaffold(
            body: Builder(
              builder: (context) => TextButton(
                key: const Key('open-diff'),
                onPressed: () => showSchemaDiffSheet(context, pin: pin),
                child: const Text('open'),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.byKey(const Key('open-diff')));
      await tester.pumpAndSettle();
      expect(find.byType(SchemaDiffSheet), findsOneWidget);
    });
  });
}
