import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:material_ui/material_ui.dart';
import 'package:serabot_mobile/api_client.dart';
import 'package:serabot_mobile/app_state.dart';
import 'package:serabot_mobile/screens/boundaries_screen.dart';

ApiClient _makeClient(Future<http.Response> Function(http.Request) handler) {
  return ApiClient.connect(
    'https://example.com',
    'z' * 43,
    httpClient: MockClient(handler),
  );
}

/// Scrolls the first scrollable ancestor until [finder] is visible, then taps.
Future<void> tapVisible(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder, warnIfMissed: false);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
      'Governance profiles card lists, exports, previews and applies profiles',
      (tester) async {
    final profiles = <Map<String, dynamic>>[
      {
        'id': 'gp1',
        'name': 'Team standard',
        'description': 'Baseline governance for all members.',
        'created_at': '2026-01-01T00:00:00Z',
        'updated_at': '2026-01-01T00:00:00Z',
        'summary': {
          'boundary_rules': 2,
          'safety_eval_cases': 3,
          'bot_configs': 1,
          'turn_limits': true,
        },
      },
    ];
    var applyDryRun = true;
    final api = _makeClient((req) async {
      final path = req.url.path;
      if (path == '/v1/boundaries' && req.method == 'GET') {
        return http.Response(jsonEncode({'boundaries': []}), 200);
      }
      if (path == '/v1/settings/turn-limits') {
        return http.Response(
          jsonEncode({
            'max_tool_calls_per_turn': 16,
            'max_tool_rounds': 8,
            'default': {
              'max_tool_calls_per_turn': 16,
              'max_tool_rounds': 8,
            },
            'ceiling': {
              'max_tool_calls_per_turn': 64,
              'max_tool_rounds': 24,
            },
            'overridden': false,
          }),
          200,
        );
      }
      if (path == '/v1/governance/profiles' && req.method == 'GET') {
        return http.Response(jsonEncode({'profiles': profiles}), 200);
      }
      if (path == '/v1/governance/profiles' && req.method == 'POST') {
        final body = jsonDecode(req.body) as Map<String, dynamic>;
        final created = <String, dynamic>{
          'id': 'gp2',
          'name': body['name'],
          'description': body['description'] ?? '',
          'created_at': '2026-01-02T00:00:00Z',
          'updated_at': '2026-01-02T00:00:00Z',
          'summary': {
            'boundary_rules': 1,
            'safety_eval_cases': 0,
            'bot_configs': 0,
            'turn_limits': false,
          },
        };
        profiles.add(created);
        return http.Response(jsonEncode({'profile': created}), 201);
      }
      if (path == '/v1/governance/export-current' && req.method == 'POST') {
        return http.Response(
          jsonEncode({
            'toml': 'schema_version = 1\n',
            'summary': {
              'boundary_rules': 1,
              'safety_eval_cases': 0,
              'bot_configs': 0,
              'turn_limits': false,
            },
          }),
          200,
        );
      }
      if (path == '/v1/governance/profiles/gp1' && req.method == 'GET') {
        return http.Response(
          jsonEncode({
            'profile': {
              'id': 'gp1',
              'name': 'Team standard',
              'description': 'Baseline governance for all members.',
              'toml': 'schema_version = 1\n',
              'created_at': '2026-01-01T00:00:00Z',
              'updated_at': '2026-01-01T00:00:00Z',
              'summary': {
                'boundary_rules': 2,
                'safety_eval_cases': 3,
                'bot_configs': 1,
                'turn_limits': true,
              },
            },
          }),
          200,
        );
      }
      if (path == '/v1/governance/profiles/gp1/apply' && req.method == 'POST') {
        applyDryRun = req.url.queryParameters['dry_run'] != 'false';
        return http.Response(
          jsonEncode({
            'dry_run': applyDryRun,
            'changes': [
              {
                'section': 'boundary_rules',
                'key': 'Block evil',
                'change': 'create',
                'detail': 'create boundary rule',
              },
            ],
            'applied': applyDryRun ? 0 : 1,
            'skipped': 0,
            'errors': [],
          }),
          200,
        );
      }
      if (path == '/v1/governance/profiles/gp1' && req.method == 'DELETE') {
        profiles.removeWhere((p) => p['id'] == 'gp1');
        return http.Response(jsonEncode({'deleted': true}), 200);
      }
      if (path == '/v1/governance/import' && req.method == 'POST') {
        final body = jsonDecode(req.body) as Map<String, dynamic>;
        final created = <String, dynamic>{
          'id': 'gp3',
          'name': body['name'],
          'description': '',
          'created_at': '2026-01-03T00:00:00Z',
          'updated_at': '2026-01-03T00:00:00Z',
          'summary': {
            'boundary_rules': 1,
            'safety_eval_cases': 0,
            'bot_configs': 0,
            'turn_limits': false,
          },
        };
        profiles.add(created);
        return http.Response(jsonEncode({'profile': created}), 201);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: BoundariesScreen(app: app)));
    await tester.pumpAndSettle();

    // The governance profiles card is present with the saved profile listed.
    expect(find.byKey(const Key('governance-profiles-card')), findsOneWidget);
    expect(find.byKey(const Key('governance-profile-gp1')), findsOneWidget);
    expect(find.text('Team standard'), findsOneWidget);

    // Export current as TOML shows the exported document.
    await tapVisible(
      tester,
      find.byKey(const Key('governance-export-current')),
    );
    expect(find.byKey(const Key('governance-exported-toml')), findsOneWidget);

    // Preview (dry-run) shows the diff preview card.
    await tapVisible(
      tester,
      find.byKey(const Key('governance-profile-preview-gp1')),
    );
    expect(find.byKey(const Key('governance-apply-preview')), findsOneWidget);
    expect(applyDryRun, isTrue);

    // Apply for real from the preview.
    await tapVisible(
      tester,
      find.byKey(const Key('governance-apply-confirm')),
    );
    expect(applyDryRun, isFalse);

    // Save current state as a new profile.
    final nameField = find.byKey(const Key('governance-profile-name'));
    await tester.ensureVisible(nameField);
    await tester.pumpAndSettle();
    await tester.enterText(nameField, 'My snapshot');
    await tapVisible(
      tester,
      find.byKey(const Key('governance-save-current')),
    );
    expect(find.byKey(const Key('governance-profile-gp2')), findsOneWidget);

    // Import a TOML profile.
    final tomlField = find.byKey(const Key('governance-import-toml'));
    await tester.ensureVisible(tomlField);
    await tester.pumpAndSettle();
    await tester.enterText(tomlField, 'schema_version = 1\n');
    final importNameField = find.byKey(const Key('governance-import-name'));
    await tester.ensureVisible(importNameField);
    await tester.pumpAndSettle();
    await tester.enterText(importNameField, 'Imported template');
    await tapVisible(
      tester,
      find.byKey(const Key('governance-import-btn')),
    );
    expect(find.byKey(const Key('governance-profile-gp3')), findsOneWidget);
  });

  testWidgets('Governance profiles card handles empty list gracefully',
      (tester) async {
    final api = _makeClient((req) async {
      final path = req.url.path;
      if (path == '/v1/boundaries' && req.method == 'GET') {
        return http.Response(jsonEncode({'boundaries': []}), 200);
      }
      if (path == '/v1/settings/turn-limits') {
        return http.Response(
          jsonEncode({
            'max_tool_calls_per_turn': 16,
            'max_tool_rounds': 8,
            'default': {
              'max_tool_calls_per_turn': 16,
              'max_tool_rounds': 8,
            },
            'ceiling': {
              'max_tool_calls_per_turn': 64,
              'max_tool_rounds': 24,
            },
            'overridden': false,
          }),
          200,
        );
      }
      if (path == '/v1/governance/profiles' && req.method == 'GET') {
        return http.Response(jsonEncode({'profiles': []}), 200);
      }
      return http.Response('{}', 200);
    });
    final app = AppState(api);
    addTearDown(app.dispose);

    await tester.pumpWidget(MaterialApp(home: BoundariesScreen(app: app)));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('governance-profiles-card')), findsOneWidget);
    expect(find.text('No governance profiles saved yet.'), findsOneWidget);
  });
}
