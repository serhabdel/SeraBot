import 'package:flutter_test/flutter_test.dart';
import 'package:serabot_mobile/workflows_models.dart';

void main() {
  test('parses pipeline list shape', () {
    final rows = parsePipelines({
      'pipelines': [
        {
          'id': 'pipe-1',
          'name': 'Daily Brief',
          'description': 'Fetch and summarize',
          'enabled': true,
          'updated_at': '2026-11-10T06:30:00Z',
          'steps': [
            {'kind': 'fetch_source', 'url': 'https://example.test/feed'},
            {'kind': 'rag_search', 'query': 'roadmap', 'top_k': 3},
            {
              'kind': 'deliver_brief',
              'sources': ['step_0', 'step_1'],
              'title': 'Brief',
            },
          ],
        },
      ],
    });
    expect(rows, isNotNull);
    final pipeline = rows!.single;
    expect(pipeline.id, 'pipe-1');
    expect(pipeline.name, 'Daily Brief');
    expect(pipeline.enabled, isTrue);
    expect(pipeline.steps.length, 3);
    expect(pipeline.steps[0].kind, 'fetch_source');
    expect(pipeline.steps[0].summary, 'https://example.test/feed');
    expect(pipeline.steps[1].kind, 'rag_search');
    expect(pipeline.steps[1].summary, 'roadmap');
    expect(pipeline.steps[2].kind, 'deliver_brief');
    expect(pipeline.steps[2].summary, 'Brief');
  });

  test('parsePipelines returns null on wrong shape', () {
    expect(parsePipelines({}), isNull);
    expect(parsePipelines({'pipelines': 'not-a-list'}), isNull);
  });

  test('parses pipeline run history with step logs', () {
    final rows = parsePipelineRuns({
      'runs': [
        {
          'id': 'run-1',
          'pipeline_id': 'pipe-1',
          'status': 'failed',
          'current_step': 1,
          'started_at': '2026-11-10T06:30:00Z',
          'finished_at': '2026-11-10T06:31:00Z',
          'error': 'step timed out',
          'cursor': {
            'steps': [
              {
                'index': 0,
                'kind': 'rag_search',
                'status': 'ok',
                'started_at': '2026-11-10T06:30:00Z',
                'finished_at': '2026-11-10T06:30:01Z',
                'output_preview': 'found 3 facts',
              },
              {
                'index': 1,
                'kind': 'extract',
                'status': 'failed',
                'started_at': '2026-11-10T06:30:01Z',
                'finished_at': '2026-11-10T06:31:00Z',
                'error': 'cursor key not found',
              },
            ],
          },
        },
      ],
    });
    expect(rows, isNotNull);
    final run = rows!.single;
    expect(run.id, 'run-1');
    expect(run.status, 'failed');
    expect(run.currentStep, 1);
    expect(run.error, 'step timed out');
    expect(run.steps.length, 2);
    expect(run.steps[0].status, 'ok');
    expect(run.steps[0].outputPreview, 'found 3 facts');
    expect(run.steps[1].status, 'failed');
    expect(run.steps[1].error, 'cursor key not found');
  });

  test('parsePipelineRuns returns null on wrong shape', () {
    expect(parsePipelineRuns({}), isNull);
    expect(parsePipelineRuns({'runs': 42}), isNull);
  });

  test('parses completed run with empty cursor', () {
    final rows = parsePipelineRuns({
      'runs': [
        {
          'id': 'run-2',
          'pipeline_id': 'pipe-1',
          'status': 'completed',
          'current_step': 3,
          'cursor': {},
        },
      ],
    });
    expect(rows, isNotNull);
    expect(rows!.single.status, 'completed');
    expect(rows.single.steps, isEmpty);
  });

  test('pipeline step summary handles all kinds', () {
    final rows = parsePipelines({
      'pipelines': [
        {
          'id': 'pipe-2',
          'name': 'All kinds',
          'steps': [
            {'kind': 'fetch_source', 'url': 'https://a.test'},
            {'kind': 'rag_search', 'query': 'q'},
            {'kind': 'sql_read', 'target': 'memories'},
            {'kind': 'extract', 'from': 'step_0', 'pattern': '/text'},
            {'kind': 'deliver_brief', 'sources': ['step_0']},
            {'kind': 'unknown_kind'},
          ],
        },
      ],
    });
    final steps = rows!.single.steps;
    expect(steps[0].summary, 'https://a.test');
    expect(steps[1].summary, 'q');
    expect(steps[2].summary, 'memories');
    expect(steps[3].summary, contains('step_0'));
    expect(steps[4].summary, 'Brief');
    expect(steps[5].summary, isEmpty);
  });
}
