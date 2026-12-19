import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/screens/usage_insights_screen.dart';
import 'package:serabot_mobile/usage_insights_models.dart';

final _token = 'b' * 43;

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

const _insightsBody = {
  'days': 7,
  'channels': [
    {'channel': 'mobile', 'turns': 3, 'tokens': 900},
  ],
  'tunnel': {'tunnels': 0, 'total_calls': 0},
  'relay_online': false,
  'models': <Object>[],
};

const _usageBody = {
  'totals': {'calls': 3, 'total_tokens': 900},
  'per_model': <Object>[],
  'tools': <Object>[],
};

const _budgetBody = {
  'status': 'warning',
  'spent_cents': 800,
  'budget_cents': 1000,
  'percent': 80.0,
  'mode': 'alert_only',
  'policy': {
    'user_id': 'u1',
    'mode': 'alert_only',
    'monthly_budget_cents': 1000,
    'fallback_route': null,
    'updated_at': '2026-11-20T09:00:00Z',
  },
  'interactive_chat': 'always_available',
};

const _roiBody = {
  'days': 30,
  'per_bot': [
    {
      'name': 'main',
      'days': 2,
      'cache_read_tokens': 500,
      'total_tokens': 2000,
      'latency_p50_ms': 250,
      'latency_p95_ms': 900,
      'failover_count': 1,
      'cost_cents': 8,
      'cache_hit_ratio': 0.25,
    },
  ],
  'per_routine': [
    {'name': 'morning_brief', 'total_tokens': 1000, 'cost_cents': 2},
  ],
};

const _footprintBody = {
  'lookback_days': 30,
  'bots': [
    {
      'bot': 'main',
      'strict_tools': false,
      'packs': ['office'],
      'preloaded_tools': 27,
      'est_pack_tokens': 3400,
      'unused_tools': ['pdf_read'],
      'prunable': true,
    },
  ],
};

/// Pumps the screen on a tall surface so every card is built and hittable
/// without scroll physics, which keeps taps reliable in tests.
Future<void> _pumpScreen(WidgetTester tester, AppState app) async {
  await tester.binding.setSurfaceSize(const Size(1200, 2600));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(MaterialApp(home: UsageInsightsScreen(app: app)));
  await tester.pumpAndSettle();
}

Future<http.Response> _handler(http.Request request) async {
  switch (request.url.path) {
    case '/v1/usage/insights':
      return _json(_insightsBody);
    case '/v1/usage':
      return _json(_usageBody);
    case '/v1/budget':
      return _json(_budgetBody);
    case '/v1/analytics/route-roi':
      return _json(_roiBody);
    case '/v1/analytics/tool-footprint':
      return _json(_footprintBody);
    default:
      return http.Response('', 404);
  }
}

void main() {
  testWidgets('budget policy and ROI cards render from the pillar-4 endpoints',
    (tester) async {
      final app = _app(_handler);
      await _pumpScreen(tester, app);

      expect(find.text('Budget policy'), findsOneWidget);
      expect(find.text('Near budget (80%)'), findsOneWidget);
      expect(
        find.textContaining(r'$8.00 of $10.00 this month'),
        findsOneWidget,
      );
      expect(find.text('Alert only'), findsOneWidget);
      expect(find.text('Downgrade routines'), findsOneWidget);
      expect(find.text('Pause routines'), findsOneWidget);

      expect(find.text('Cost & cache-hit leaderboard'), findsOneWidget);
      expect(find.text('Per bot'), findsOneWidget);
      expect(find.text('Per routine'), findsOneWidget);
      expect(find.byKey(const Key('roi-bot-main')), findsOneWidget);
      expect(find.text('morning_brief'), findsOneWidget);
      expect(find.text(r'$0.08'), findsOneWidget);
      expect(find.textContaining('25% cache hit'), findsOneWidget);
      expect(find.text('Tool-pack footprint'), findsOneWidget);
      expect(find.textContaining('strict_tools candidate'), findsOneWidget);
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('saving a downgrade policy PUTs the wire shape', (tester) async {
    http.Request? savedPut;
    final app = _app((request) async {
      if (request.method == 'PUT' && request.url.path == '/v1/budget') {
        savedPut = request;
        return _json({
          ..._budgetBody,
          'status': 'ok',
          'mode': 'downgrade_routines',
          'policy': {
            'user_id': 'u1',
            'mode': 'downgrade_routines',
            'monthly_budget_cents': 5000,
            'fallback_route': {'provider': 'cheap', 'model': 'small'},
            'updated_at': '2026-11-20T10:00:00Z',
          },
        });
      }
      return _handler(request);
    });
    await _pumpScreen(tester, app);

    await tester.tap(find.text('Downgrade routines'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const Key('budget-dollars')), '50');
    await tester.enterText(
      find.byKey(const Key('budget-fallback-provider')),
      'cheap',
    );
    await tester.enterText(
      find.byKey(const Key('budget-fallback-model')),
      'small',
    );
    await tester.tap(find.byKey(const Key('budget-save')));
    await tester.pumpAndSettle();

    expect(savedPut, isNotNull);
    final body = jsonDecode(savedPut!.body) as Map<String, dynamic>;
    expect(body['mode'], 'downgrade_routines');
    expect(body['monthly_budget_cents'], 5000);
    expect(body['fallback_route'], {'provider': 'cheap', 'model': 'small'});
    // The refreshed envelope is shown.
    expect(find.text('Within budget'), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('downgrade without a fallback route shows a form error', (
    tester,
  ) async {
    var putCalled = false;
    final app = _app((request) async {
      if (request.method == 'PUT' && request.url.path == '/v1/budget') {
        putCalled = true;
        return _json(_budgetBody);
      }
      return _handler(request);
    });
    await _pumpScreen(tester, app);

    await tester.tap(find.text('Downgrade routines'));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('budget-save')));
    await tester.pumpAndSettle();

    expect(putCalled, isFalse, reason: 'client-side validation blocks the PUT');
    expect(
      find.text('Downgrade routines needs a fallback provider and model.'),
      findsOneWidget,
    );
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('older servers without the new endpoints keep the screen working',
    (tester) async {
      final app = _app((request) async {
        if (request.url.path == '/v1/usage/insights') {
          return _json(_insightsBody);
        }
        if (request.url.path == '/v1/usage') {
          return _json(_usageBody);
        }
        return http.Response('', 404);
      });
      await _pumpScreen(tester, app);

      expect(find.text('Phone app'), findsOneWidget);
      expect(
        find.text('Budget endpoints are not available on this server.'),
        findsOneWidget,
      );
      expect(
        find.text('Route ROI endpoints are not available on this server.'),
        findsOneWidget,
      );
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  group('ApiClient pillar-4 endpoints', () {
    test('providerCanary POSTs to the provider route and parses the report', () async {
      http.Request? seen;
      final client = ApiClient.connect(
        'https://example.com',
        _token,
        getRetryDelays: const [],
        httpClient: MockClient((request) async {
          seen = request;
          return _json({
            'provider': 'default',
            'model': 'synthetic-model',
            'passed': true,
            'checks': [
              {'name': 'boundary', 'passed': true, 'detail': 'ok'},
              {'name': 'schema', 'passed': true, 'detail': 'ok'},
              {
                'name': 'prompt_adherence',
                'skipped': true,
                'detail': 'no credential yet',
              },
            ],
          });
        }),
      );
      final report = await client.providerCanary(
        'default',
        model: 'synthetic-model',
      );
      expect(seen?.method, 'POST');
      expect(seen?.url.path, '/v1/providers/default/canary');
      expect(
        (jsonDecode(seen!.body) as Map<String, dynamic>)['model'],
        'synthetic-model',
      );
      expect(report.passed, isTrue);
      expect(report.checks, hasLength(3));
      expect(report.checks[2].verdict, 'skipped');
    });

    test('providerCanary rejects an invalid provider id without HTTP', () async {
      var called = false;
      final client = ApiClient.connect(
        'https://example.com',
        _token,
        getRetryDelays: const [],
        httpClient: MockClient((request) async {
          called = true;
          return _json({});
        }),
      );
      await expectLater(
        client.providerCanary('bad id!'),
        throwsA(isA<ApiException>()),
      );
      expect(called, isFalse);
    });

    test('saveBudget validates mode and cents without HTTP', () async {
      var called = false;
      final client = ApiClient.connect(
        'https://example.com',
        _token,
        getRetryDelays: const [],
        httpClient: MockClient((request) async {
          called = true;
          return _json(_budgetBody);
        }),
      );
      await expectLater(
        client.saveBudget(
          const BudgetUpdate(mode: 'yolo', monthlyBudgetCents: 100),
        ),
        throwsA(isA<ApiException>()),
      );
      await expectLater(
        client.saveBudget(
          const BudgetUpdate(mode: 'alert_only', monthlyBudgetCents: -1),
        ),
        throwsA(isA<ApiException>()),
      );
      expect(called, isFalse);
      final view = await client.saveBudget(
        const BudgetUpdate(mode: 'alert_only', monthlyBudgetCents: 1000),
      );
      expect(called, isTrue);
      expect(view.status, 'warning');
    });

    test('budget, routeRoi and toolFootprint parse their envelopes', () async {
      final client = ApiClient.connect(
        'https://example.com',
        _token,
        getRetryDelays: const [],
        httpClient: MockClient(_handler),
      );
      final budget = await client.budget();
      expect(budget.status, 'warning');
      expect(budget.policy?.monthlyBudgetCents, 1000);
      final roi = await client.routeRoi(days: 30);
      expect(roi.perBot.first.name, 'main');
      expect(roi.perRoutine.first.name, 'morning_brief');
      final footprint = await client.toolFootprint(days: 30);
      expect(footprint.bots.first.prunable, isTrue);
      await expectLater(
        client.routeRoi(days: 0),
        throwsA(isA<ApiException>()),
      );
    });
  });
}
