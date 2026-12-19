import 'package:flutter_test/flutter_test.dart';
import 'package:serabot_mobile/usage_insights_models.dart';

void main() {
  group('budget models parse defensively', () {
    test('BudgetView parses a full envelope', () {
      final view = BudgetView.fromJson({
        'status': 'warning',
        'spent_cents': 800,
        'budget_cents': 1000,
        'percent': 80.0,
        'mode': 'pause_routines',
        'policy': {
          'user_id': 'u1',
          'mode': 'pause_routines',
          'monthly_budget_cents': 1000,
          'fallback_route': {'provider': 'cheap', 'model': 'small'},
          'updated_at': '2026-11-20T09:00:00Z',
        },
        'interactive_chat': 'always_available',
      });
      expect(view.status, 'warning');
      expect(view.spentCents, 800);
      expect(view.budgetCents, 1000);
      expect(view.mode, 'pause_routines');
      final policy = view.policy!;
      expect(policy.monthlyBudgetCents, 1000);
      expect(policy.fallbackRoute?.provider, 'cheap');
      expect(policy.fallbackRoute?.model, 'small');
      expect(policy.fallbackRoute?.account, isNull);
    });

    test('missing and wrong-typed fields fall back to defaults', () {
      final view = BudgetView.fromJson({});
      expect(view.status, 'ok');
      expect(view.budgetCents, 0);
      expect(view.policy, isNull);
      final nullPolicy = BudgetView.fromJson({'policy': null});
      expect(nullPolicy.policy, isNull);
      final wrongTypes = BudgetView.fromJson({
        'status': 42,
        'spent_cents': 'abc',
        'policy': 'nope',
      });
      // Wrong-typed values fall back to the safe defaults, not a throw.
      expect(wrongTypes.status, 'ok');
      expect(wrongTypes.mode, 'alert_only');
      expect(wrongTypes.spentCents, 0);
    });

    test('BudgetUpdate serializes the wire shape', () {
      const update = BudgetUpdate(
        mode: 'downgrade_routines',
        monthlyBudgetCents: 5000,
        fallbackRoute: BudgetFallbackRoute(provider: 'cheap', model: 'small'),
      );
      expect(update.toJson(), {
        'mode': 'downgrade_routines',
        'monthly_budget_cents': 5000,
        'fallback_route': {'provider': 'cheap', 'model': 'small'},
      });
      const noRoute = BudgetUpdate(
        mode: 'alert_only',
        monthlyBudgetCents: 0,
      );
      expect(noRoute.toJson()['fallback_route'], isNull);
    });
  });

  group('route ROI models parse defensively', () {
    test('RouteRoiReport parses per-bot and per-routine rows', () {
      final report = RouteRoiReport.fromJson({
        'days': 30,
        'per_bot': [
          {
            'name': 'main',
            'days': 3,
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
          {'name': 'morning_brief', 'cost_cents': 2, 'failover_count': 1},
        ],
      });
      expect(report.days, 30);
      expect(report.perBot, hasLength(1));
      expect(report.perBot.first.name, 'main');
      expect(report.perBot.first.cacheHitPercent, 25);
      expect(report.perBot.first.latencyP50Ms, 250);
      expect(report.perRoutine.first.name, 'morning_brief');
      expect(report.isEmpty, isFalse);
    });

    test('empty and wrong-typed rows degrade to empty lists', () {
      final report = RouteRoiReport.fromJson({});
      expect(report.isEmpty, isTrue);
      final wrong = RouteRoiReport.fromJson({
        'per_bot': 'nope',
        'per_routine': [
          'not-a-map',
          {'name': 'ok'},
        ],
      });
      expect(wrong.perBot, isEmpty);
      expect(wrong.perRoutine, hasLength(1));
      expect(wrong.perRoutine.first.costCents, 0);
    });

    test('ToolFootprintReport parses bots and flags', () {
      final report = ToolFootprintReport.fromJson({
        'lookback_days': 30,
        'bots': [
          {
            'bot': 'main',
            'strict_tools': false,
            'packs': ['office'],
            'preloaded_tools': 27,
            'est_pack_tokens': 3400,
            'unused_tools': ['pdf_read', 'xlsx_read'],
            'prunable': true,
          },
        ],
      });
      expect(report.bots, hasLength(1));
      final bot = report.bots.first;
      expect(bot.bot, 'main');
      expect(bot.packs, ['office']);
      expect(bot.unusedTools, ['pdf_read', 'xlsx_read']);
      expect(bot.prunable, isTrue);
      expect(bot.strictTools, isFalse);
    });
  });

  group('canary models parse defensively', () {
    test('CanaryReport parses checks with verdicts', () {
      final report = CanaryReport.fromJson({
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
      expect(report.passed, isTrue);
      expect(report.checks, hasLength(3));
      expect(report.checks[0].verdict, 'passed');
      expect(report.checks[2].verdict, 'skipped');
      expect(report.checks[2].passed, isFalse);
    });

    test('a failed check reads FAILED', () {
      const check = CanaryCheck(name: 'schema', detail: 'rejected');
      expect(check.verdict, 'FAILED');
      final report = CanaryReport.fromJson({});
      expect(report.passed, isFalse);
      expect(report.checks, isEmpty);
    });
  });

  group('budget helpers', () {
    test('mode and status labels read well', () {
      expect(budgetModeLabel('alert_only'), 'Alert only');
      expect(budgetModeLabel('downgrade_routines'), 'Downgrade routines');
      expect(budgetModeLabel('pause_routines'), 'Pause routines');
      expect(budgetStatusLabel('ok'), 'Within budget');
      expect(budgetStatusLabel('warning'), 'Near budget (80%)');
      expect(budgetStatusLabel('critical'), 'Budget reached (100%)');
      expect(budgetModes, ['alert_only', 'downgrade_routines', 'pause_routines']);
    });

    test('formatCents renders dollars and cents', () {
      expect(formatCents(0), r'$0.00');
      expect(formatCents(5), r'$0.05');
      expect(formatCents(1234), r'$12.34');
      expect(formatCents(-1234), r'-$12.34');
    });

    test('budgetPercent guards empty budgets and caps display', () {
      expect(budgetPercent(0, 1000), 0);
      expect(budgetPercent(500, 0), 0);
      expect(budgetPercent(800, 1000), 80);
      expect(budgetPercent(1200, 1000), 120);
      expect(budgetPercent(10 * 1000 * 1000, 1000), 999);
    });
  });
}
