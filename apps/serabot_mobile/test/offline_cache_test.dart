import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:serabot_mobile/offline_cache.dart';

void main() {
  late Directory tempDir;
  late OfflineCache cache;

  setUp(() async {
    tempDir = await Directory.systemTemp.createTemp('offline_cache_test');
    cache = OfflineCache(documentsDir: () async => tempDir);
  });

  tearDown(() async {
    if (await tempDir.exists()) {
      await tempDir.delete(recursive: true);
    }
  });

  group('CacheEntry', () {
    test('round-trips through JSON', () {
      final entry = CacheEntry(
        data: {'conversations': [1, 2, 3]},
        savedAt: DateTime.utc(2026, 1, 15, 12, 30),
      );
      final decoded = CacheEntry.fromJson(
        jsonDecode(jsonEncode(entry.toJson())) as Map<String, dynamic>,
      );
      expect(decoded.data['conversations'], [1, 2, 3]);
      expect(decoded.savedAt, DateTime.utc(2026, 1, 15, 12, 30));
    });

    test('fromJson tolerates missing fields', () {
      final entry = CacheEntry.fromJson(const {});
      expect(entry.data, isEmpty);
      expect(entry.savedAt.millisecondsSinceEpoch, 0);
    });
  });

  group('OfflineCache put/get', () {
    test('writes and reads back a payload', () async {
      await cache.put(CacheKind.conversations, {
        'conversations': [
          {'id': 'c1', 'title': 'Hello'},
        ],
      });
      final entry = await cache.get(CacheKind.conversations);
      expect(entry, isNotNull);
      expect(entry!.data['conversations'], hasLength(1));
      expect(entry.savedAt.isAfter(DateTime.utc(2020)), isTrue);
    });

    test('returns null for a kind that was never cached', () async {
      expect(await cache.get(CacheKind.prompts), isNull);
    });

    test('returns null for a corrupt cache file', () async {
      await cache.put(CacheKind.today, {'snapshot': 'ok'});
      final dir = Directory('${tempDir.path}/offline_cache');
      await File('${dir.path}/today.json').writeAsString('not json{{{');
      expect(await cache.get(CacheKind.today), isNull);
    });

    test('kinds are independent', () async {
      await cache.put(CacheKind.conversations, {'a': 1});
      await cache.put(CacheKind.pinned, {'b': 2});
      expect((await cache.get(CacheKind.conversations))!.data['a'], 1);
      expect((await cache.get(CacheKind.pinned))!.data['b'], 2);
      expect(await cache.get(CacheKind.today), isNull);
    });
  });

  group('OfflineCache fetchThrough', () {
    test('caches a successful fetch', () async {
      var calls = 0;
      final entry = await cache.fetchThrough(CacheKind.prompts, () async {
        calls++;
        return {'prompts': ['a']};
      });
      expect(calls, 1);
      expect(entry!.data['prompts'], ['a']);
      // Second read comes from the cache file.
      final cached = await cache.get(CacheKind.prompts);
      expect(cached!.data['prompts'], ['a']);
    });

    test('falls back to cache when fetch fails', () async {
      await cache.put(CacheKind.today, {'snapshot': 'cached'});
      final entry = await cache.fetchThrough(CacheKind.today, () async {
        throw StateError('offline');
      });
      expect(entry, isNotNull);
      expect(entry!.data['snapshot'], 'cached');
    });

    test('returns null when fetch fails and nothing is cached', () async {
      final entry = await cache.fetchThrough(CacheKind.pinned, () async {
        throw StateError('offline');
      });
      expect(entry, isNull);
    });
  });

  group('OutboxDraft', () {
    test('round-trips through JSON', () {
      final draft = OutboxDraft(
        id: 'd1',
        conversationId: 'c1',
        text: 'hello',
        queuedAt: DateTime.utc(2026, 2, 1),
      );
      final decoded = OutboxDraft.fromJson(
        jsonDecode(jsonEncode(draft.toJson())) as Map<String, dynamic>,
      );
      expect(decoded.id, 'd1');
      expect(decoded.conversationId, 'c1');
      expect(decoded.text, 'hello');
      expect(decoded.conflict, isFalse);
    });

    test('withConflict flags the draft with a reason', () {
      final draft = OutboxDraft(
        id: 'd1',
        conversationId: 'c1',
        text: 'hello',
        queuedAt: DateTime.utc(2026, 2, 1),
      );
      final flagged = draft.withConflict('conversation archived');
      expect(flagged.conflict, isTrue);
      expect(flagged.conflictReason, 'conversation archived');
      expect(flagged.text, 'hello');
    });
  });

  group('OfflineCache outbox', () {
    test('enqueue and list drafts', () async {
      await cache.enqueueDraft('c1', 'first');
      await cache.enqueueDraft('c2', 'second');
      final drafts = await cache.outboxDrafts();
      expect(drafts, hasLength(2));
      expect(drafts[0].text, 'first');
      expect(drafts[1].text, 'second');
      expect(drafts[0].conflict, isFalse);
    });

    test('reconcile submits accepted drafts and drops them', () async {
      await cache.enqueueDraft('c1', 'deliver me');
      final result = await cache.reconcileOutbox((draft) async => true);
      expect(result.submitted, hasLength(1));
      expect(result.conflicts, isEmpty);
      expect(await cache.outboxDrafts(), isEmpty);
    });

    test('reconcile flags rejected drafts as conflicts and keeps them',
        () async {
      await cache.enqueueDraft('c1', 'stuck');
      final result = await cache.reconcileOutbox((draft) async => false);
      expect(result.submitted, isEmpty);
      expect(result.conflicts, hasLength(1));
      expect(result.conflicts[0].conflict, isTrue);
      // The conflict stays in the outbox for explicit resolution.
      final remaining = await cache.outboxDrafts();
      expect(remaining, hasLength(1));
      expect(remaining[0].conflict, isTrue);
      expect(remaining[0].conflictReason, isNotNull);
    });

    test('reconcile flags drafts whose submit throws', () async {
      await cache.enqueueDraft('c1', 'boom');
      final result = await cache.reconcileOutbox((draft) async {
        throw StateError('network down');
      });
      expect(result.conflicts, hasLength(1));
      expect(result.conflicts[0].conflictReason, contains('network down'));
    });

    test('already-flagged conflicts are not re-submitted', () async {
      await cache.enqueueDraft('c1', 'stuck');
      await cache.reconcileOutbox((draft) async => false);
      var calls = 0;
      final result = await cache.reconcileOutbox((draft) async {
        calls++;
        return true;
      });
      expect(calls, 0, reason: 'flagged drafts must not auto-replay');
      expect(result.conflicts, hasLength(1));
      expect(result.submitted, isEmpty);
    });

    test('removeDraft drops a single draft', () async {
      final a = await cache.enqueueDraft('c1', 'a');
      await cache.enqueueDraft('c2', 'b');
      await cache.removeDraft(a.id);
      final drafts = await cache.outboxDrafts();
      expect(drafts, hasLength(1));
      expect(drafts[0].text, 'b');
    });

    test('mixed reconcile: some submit, some conflict', () async {
      await cache.enqueueDraft('c1', 'ok');
      await cache.enqueueDraft('c2', 'fail');
      final result = await cache.reconcileOutbox(
        (draft) async => draft.conversationId == 'c1',
      );
      expect(result.submitted, hasLength(1));
      expect(result.conflicts, hasLength(1));
      final remaining = await cache.outboxDrafts();
      expect(remaining, hasLength(1));
      expect(remaining[0].conversationId, 'c2');
      expect(remaining[0].conflict, isTrue);
    });
  });

  group('OfflineCache clearAll', () {
    test('removes every cached payload and the outbox', () async {
      await cache.put(CacheKind.conversations, {'a': 1});
      await cache.put(CacheKind.today, {'b': 2});
      await cache.enqueueDraft('c1', 'draft');
      await cache.clearAll();
      expect(await cache.get(CacheKind.conversations), isNull);
      expect(await cache.get(CacheKind.today), isNull);
      expect(await cache.outboxDrafts(), isEmpty);
    });
  });
}
