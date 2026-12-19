/// Offline read cache (0.75.4, Pillar 5): recent conversation headers, pinned
/// messages, the Today snapshot and Prompts are cached as JSON files under the
/// app's documents directory. Every fetch writes through to the cache; when
/// the device is offline the cached copy is served instead, stamped with the
/// time it was saved so the UI can show an explicit "cached" badge.
///
/// The outbox holds drafts queued while offline. On reconnect each draft is
/// reconciled against the server: a draft whose conversation still accepts
/// turns is submitted, otherwise it is flagged with a conflict badge for the
/// member to resolve explicitly. Nothing is silently dropped or replayed.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:connectivity_plus/connectivity_plus.dart';
import 'package:path_provider/path_provider.dart';

/// What kind of payload a cache entry holds.
enum CacheKind {
  conversations,
  pinned,
  today,
  prompts,
}

extension CacheKindName on CacheKind {
  String get fileName => switch (this) {
    CacheKind.conversations => 'conversations.json',
    CacheKind.pinned => 'pinned.json',
    CacheKind.today => 'today.json',
    CacheKind.prompts => 'prompts.json',
  };
}

/// One cached payload with the time it was saved.
class CacheEntry {
  const CacheEntry({required this.data, required this.savedAt});

  final Map<String, dynamic> data;
  final DateTime savedAt;

  factory CacheEntry.fromJson(Map<String, dynamic> json) => CacheEntry(
        data: (json['data'] as Map<String, dynamic>?) ?? const {},
        savedAt: DateTime.tryParse(json['saved_at'] as String? ?? '')
            ?? DateTime.fromMillisecondsSinceEpoch(0, isUtc: true),
      );

  Map<String, dynamic> toJson() => {
        'data': data,
        'saved_at': savedAt.toUtc().toIso8601String(),
      };
}

/// One draft queued while offline, waiting to reconcile on reconnect.
class OutboxDraft {
  const OutboxDraft({
    required this.id,
    required this.conversationId,
    required this.text,
    required this.queuedAt,
    this.conflict = false,
    this.conflictReason,
  });

  final String id;
  final String conversationId;
  final String text;
  final DateTime queuedAt;
  final bool conflict;
  final String? conflictReason;

  factory OutboxDraft.fromJson(Map<String, dynamic> json) => OutboxDraft(
        id: json['id'] as String? ?? '',
        conversationId: json['conversation_id'] as String? ?? '',
        text: json['text'] as String? ?? '',
        queuedAt: DateTime.tryParse(json['queued_at'] as String? ?? '')
            ?? DateTime.fromMillisecondsSinceEpoch(0, isUtc: true),
        conflict: json['conflict'] as bool? ?? false,
        conflictReason: json['conflict_reason'] as String?,
      );

  Map<String, dynamic> toJson() => {
        'id': id,
        'conversation_id': conversationId,
        'text': text,
        'queued_at': queuedAt.toUtc().toIso8601String(),
        'conflict': conflict,
        'conflict_reason': conflictReason,
      };

  OutboxDraft withConflict(String reason) => OutboxDraft(
        id: id,
        conversationId: conversationId,
        text: text,
        queuedAt: queuedAt,
        conflict: true,
        conflictReason: reason,
      );
}

/// Result of reconciling the outbox against the server on reconnect.
class OutboxReconcileResult {
  const OutboxReconcileResult({
    required this.submitted,
    required this.conflicts,
  });

  final List<OutboxDraft> submitted;
  final List<OutboxDraft> conflicts;
}

/// File-backed offline cache and outbox. All state lives under the app's
/// documents directory; nothing leaves the device except explicit submits.
class OfflineCache {
  OfflineCache({Future<Directory> Function()? documentsDir})
      : _documentsDir = documentsDir ?? getApplicationDocumentsDirectory;

  final Future<Directory> Function() _documentsDir;

  Future<Directory> _dir() async {
    final docs = await _documentsDir();
    final dir = Directory('${docs.path}/offline_cache');
    if (!await dir.exists()) {
      await dir.create(recursive: true);
    }
    return dir;
  }

  // The directory is resolved lazily and memoised for synchronous path use.
  Directory? _dirSync;

  Future<void> _ensureDir() async {
    _dirSync ??= await _dir();
  }

  /// Whether the device currently has a network route.
  static Future<bool> isOnline() async {
    try {
      final results = await Connectivity().checkConnectivity();
      return results.any((r) => r != ConnectivityResult.none);
    } catch (_) {
      // When connectivity cannot be determined, assume online so the normal
      // fetch path runs and fails (or succeeds) on its own.
      return true;
    }
  }

  /// Write a payload into the cache, stamping the save time.
  Future<void> put(CacheKind kind, Map<String, dynamic> data) async {
    await _ensureDir();
    final entry = CacheEntry(data: data, savedAt: DateTime.now().toUtc());
    final file = File('${_dirSync!.path}/${kind.fileName}');
    await file.writeAsString(jsonEncode(entry.toJson()), flush: true);
  }

  /// Read a cached payload, or null when none exists or it is corrupt.
  Future<CacheEntry?> get(CacheKind kind) async {
    await _ensureDir();
    final file = File('${_dirSync!.path}/${kind.fileName}');
    if (!await file.exists()) {
      return null;
    }
    try {
      final raw = await file.readAsString();
      final json = jsonDecode(raw) as Map<String, dynamic>;
      return CacheEntry.fromJson(json);
    } catch (_) {
      return null;
    }
  }

  /// Fetch-through helper: run [fetch], cache the result, and return it. When
  /// the device is offline and [fetch] fails, serve the cached copy instead.
  /// Returns null when both the network and the cache have nothing.
  Future<CacheEntry?> fetchThrough(
    CacheKind kind,
    Future<Map<String, dynamic>> Function() fetch,
  ) async {
    if (await isOnline()) {
      try {
        final data = await fetch();
        await put(kind, data);
        return CacheEntry(data: data, savedAt: DateTime.now().toUtc());
      } catch (_) {
        // Fall through to the cache below.
      }
    }
    return get(kind);
  }

  // ------------------------------------------------------------- outbox --

  File _outboxFile() => File('${_dirSync!.path}/outbox.json');

  /// All queued drafts, oldest first.
  Future<List<OutboxDraft>> outboxDrafts() async {
    await _ensureDir();
    final file = _outboxFile();
    if (!await file.exists()) {
      return const [];
    }
    try {
      final raw = await file.readAsString();
      final list = jsonDecode(raw) as List<dynamic>;
      return list
          .map((e) => OutboxDraft.fromJson(e as Map<String, dynamic>))
          .toList();
    } catch (_) {
      return const [];
    }
  }

  Future<void> _saveOutbox(List<OutboxDraft> drafts) async {
    await _ensureDir();
    await _outboxFile().writeAsString(
      jsonEncode(drafts.map((d) => d.toJson()).toList()),
      flush: true,
    );
  }

  /// Queue a draft while offline. Returns the queued draft.
  Future<OutboxDraft> enqueueDraft(String conversationId, String text) async {
    final drafts = await outboxDrafts();
    final draft = OutboxDraft(
      id: DateTime.now().microsecondsSinceEpoch.toString(),
      conversationId: conversationId,
      text: text,
      queuedAt: DateTime.now().toUtc(),
    );
    await _saveOutbox([...drafts, draft]);
    return draft;
  }

  /// Reconcile the outbox on reconnect. [submit] sends one draft and returns
  /// true when the server accepted it; a false return (or a throw) marks the
  /// draft as an explicit conflict instead of dropping it. Submitted drafts
  /// leave the outbox; conflicts stay with a badge reason.
  Future<OutboxReconcileResult> reconcileOutbox(
    Future<bool> Function(OutboxDraft draft) submit,
  ) async {
    final drafts = await outboxDrafts();
    final submitted = <OutboxDraft>[];
    final conflicts = <OutboxDraft>[];
    final remaining = <OutboxDraft>[];
    for (final draft in drafts) {
      if (draft.conflict) {
        // Already flagged: stays until the member resolves it explicitly.
        conflicts.add(draft);
        remaining.add(draft);
        continue;
      }
      bool ok = false;
      String? reason;
      try {
        ok = await submit(draft);
        if (!ok) {
          reason = 'The server did not accept this draft.';
        }
      } catch (e) {
        reason = 'Submit failed: $e';
      }
      if (ok) {
        submitted.add(draft);
      } else {
        final flagged = draft.withConflict(
          reason ?? 'Could not be delivered.',
        );
        conflicts.add(flagged);
        remaining.add(flagged);
      }
    }
    await _saveOutbox(remaining);
    return OutboxReconcileResult(
      submitted: submitted,
      conflicts: conflicts,
    );
  }

  /// Drop one draft (the member resolved or discarded it explicitly).
  Future<void> removeDraft(String id) async {
    final drafts = await outboxDrafts();
    await _saveOutbox(drafts.where((d) => d.id != id).toList());
  }

  /// Clear every cached payload and the outbox (used on sign-out).
  Future<void> clearAll() async {
    await _ensureDir();
    final dir = _dirSync!;
    if (await dir.exists()) {
      await dir.delete(recursive: true);
    }
    _dirSync = null;
  }
}
