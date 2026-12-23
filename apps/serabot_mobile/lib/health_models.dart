// Bot health (`GET /v1/bots/health`), server storage health
// (`GET /v1/ops/storage`, owner only) and the bot catalog
// (`GET /v1/bots/catalog`). Parsing is tolerant: a missing number is zero.

int _int(Object? v) => v is num ? v.toInt() : 0;
String _text(Object? v) => v is String ? v : '';

class BotHealth {
  const BotHealth({
    required this.bot,
    required this.turns,
    required this.successPercent,
    required this.avgMs,
    required this.p95Ms,
    required this.failovers,
    required this.topTool,
    required this.topToolFailures,
    required this.needsAttention,
    required this.reason,
  });

  factory BotHealth.fromJson(Map<String, dynamic> json) {
    final tools = json['top_failing_tools'];
    final first = tools is List && tools.isNotEmpty && tools.first is Map
        ? tools.first as Map
        : const {};
    final percent = json['success_percent'];
    return BotHealth(
      bot: _text(json['bot']),
      turns: _int(json['turns']),
      successPercent: percent is num ? percent.toDouble() : null,
      avgMs: _int(json['avg_ms']),
      p95Ms: _int(json['p95_ms']),
      failovers: _int(json['failovers']),
      topTool: _text(first['tool']),
      topToolFailures: _int(first['failures']),
      needsAttention: json['needs_attention'] == true,
      reason: _text(json['reason']),
    );
  }

  final String bot;
  final int turns;
  final double? successPercent;
  final int avgMs;
  final int p95Ms;
  final int failovers;
  final String topTool;
  final int topToolFailures;
  final bool needsAttention;
  final String reason;
}

/// "850 ms", "2.4 s", "3 min 5 s"; "no data" for zero.
String durationLabel(int ms) {
  if (ms <= 0) {
    return 'no data';
  }
  if (ms < 1000) {
    return '$ms ms';
  }
  if (ms < 60000) {
    return '${(ms / 1000).toStringAsFixed(1)} s';
  }
  final seconds = ms ~/ 1000;
  return '${seconds ~/ 60} min ${seconds % 60} s';
}

class StorageHealth {
  const StorageHealth({
    required this.sizeBytes,
    required this.walFrames,
    required this.walBusy,
    required this.journalMode,
    required this.lastBackupAt,
    required this.lastBackupOk,
    required this.lastRestoreOk,
    required this.restoreDetail,
  });

  factory StorageHealth.fromJson(Map<String, dynamic> json) => StorageHealth(
    sizeBytes: _int(json['size_bytes']),
    walFrames: _int(json['wal_frames']),
    walBusy: json['wal_busy'] == true,
    journalMode: _text(json['journal_mode']),
    lastBackupAt: _text(json['last_backup_at']),
    lastBackupOk: json['last_backup_ok'] as bool?,
    lastRestoreOk: json['last_restore_ok'] as bool?,
    restoreDetail: _text(json['last_restore_detail']),
  );

  final int sizeBytes;
  final int walFrames;
  final bool walBusy;
  final String journalMode;
  final String lastBackupAt;
  final bool? lastBackupOk;
  final bool? lastRestoreOk;
  final String restoreDetail;

  bool get needsAttention =>
      walBusy ||
      walFrames > 10000 ||
      lastBackupOk == false ||
      lastRestoreOk == false;

  String get backupSummary => switch ((lastBackupOk, lastRestoreOk)) {
    (true, true) => 'Backup and test restore passed',
    (true, false) => 'Backup made, but the test restore failed',
    (false, _) => 'The last backup failed',
    _ => 'No backup recorded yet',
  };
}

class CatalogBot {
  const CatalogBot({
    required this.id,
    required this.title,
    required this.description,
    required this.installed,
    required this.enabled,
  });

  factory CatalogBot.fromJson(Map<String, dynamic> json) => CatalogBot(
    id: _text(json['id']),
    title: _text(json['title']),
    description: _text(json['description']),
    installed: json['installed'] == true,
    enabled: json['enabled'] == true,
  );

  final String id;
  final String title;
  final String description;
  final bool installed;
  final bool enabled;

  String get label => title.isNotEmpty ? title : id;
}
