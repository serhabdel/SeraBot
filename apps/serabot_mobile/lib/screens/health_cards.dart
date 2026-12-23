import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../health_models.dart';
import '../status.dart';
import '../widgets.dart';

/// A card that loads itself. It takes no space when the server has no such
/// route (or the account may not see it), and keeps the last answer with a
/// retry when a refresh fails.
abstract class _LoadingCardState<W extends StatefulWidget, T> extends State<W>
    with AutomaticKeepAliveClientMixin {
  T? data;
  String? error;
  bool loading = true;
  int _generation = 0;

  Future<T?> fetch();

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    load();
  }

  Future<void> load() async {
    final generation = ++_generation;
    setState(() {
      loading = true;
      error = null;
    });
    try {
      final next = await fetch();
      if (!mounted || generation != _generation) {
        return;
      }
      setState(() {
        data = next;
        loading = false;
      });
    } on ApiException catch (e) {
      if (!mounted || generation != _generation) {
        return;
      }
      setState(() {
        error = e.messageForUser();
        loading = false;
      });
    }
  }

  Widget frame(BuildContext context, String title, List<Widget> children) {
    return Padding(
      padding: const EdgeInsets.only(top: 12),
      child: Card(
        margin: EdgeInsets.zero,
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Semantics(
                      header: true,
                      child: Text(
                        title,
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                    ),
                  ),
                  IconButton(
                    tooltip: 'Refresh ${title.toLowerCase()}',
                    onPressed: loading ? null : load,
                    icon: const Icon(Icons.refresh),
                  ),
                ],
              ),
              if (error != null) ...[
                ErrorBanner(error!, onRetry: load),
                const SizedBox(height: 8),
              ],
              if (loading && data == null) const LinearProgressIndicator(),
              ...children,
            ],
          ),
        ),
      ),
    );
  }
}

/// Bot health for the signed-in member's own bots.
class BotHealthCard extends StatefulWidget {
  const BotHealthCard({super.key, required this.client, required this.days});
  final ApiClient client;
  final int days;

  @override
  State<BotHealthCard> createState() => _BotHealthCardState();
}

class _BotHealthCardState
    extends _LoadingCardState<BotHealthCard, List<BotHealth>> {
  @override
  Future<List<BotHealth>?> fetch() =>
      widget.client.botHealth(days: widget.days);

  @override
  void didUpdateWidget(BotHealthCard old) {
    super.didUpdateWidget(old);
    if (old.days != widget.days) {
      data = null;
      load();
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final bots = data;
    if (bots == null && error == null && !loading) {
      return const SizedBox.shrink();
    }
    final small = Theme.of(context).textTheme.bodySmall;
    return frame(context, 'Bot health', [
      if (bots != null && bots.isEmpty)
        const Text('No bot turns in this period.'),
      for (final b in bots ?? const <BotHealth>[])
        Padding(
          key: Key('bot-health-${b.bot}'),
          padding: const EdgeInsets.only(top: 12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(b.bot, style: Theme.of(context).textTheme.titleSmall),
                  StatusChip(
                    level: b.needsAttention
                        ? StatusLevel.near
                        : StatusLevel.ok,
                    label: b.needsAttention ? 'Needs attention' : 'OK',
                  ),
                ],
              ),
              if (b.needsAttention && b.reason.isNotEmpty) Text(b.reason),
              Text(
                '${b.turns} turns · '
                '${b.successPercent == null ? 'none finished' : '${b.successPercent!.round()}% succeeded'}',
                style: small,
              ),
              Text(
                'Typical ${durationLabel(b.avgMs)}, slowest 5% ${durationLabel(b.p95Ms)}',
                style: small,
              ),
              if (b.topTool.isNotEmpty)
                Text(
                  'Most failures: ${b.topTool} (${b.topToolFailures})',
                  style: small,
                ),
              if (b.failovers > 0)
                Text('Switched model ${b.failovers} times', style: small),
            ],
          ),
        ),
    ]);
  }
}

/// Server storage and backups. Only the owner's account ever sees it.
class StorageHealthCard extends StatefulWidget {
  const StorageHealthCard({super.key, required this.client});
  final ApiClient client;

  @override
  State<StorageHealthCard> createState() => _StorageHealthCardState();
}

class _StorageHealthCardState
    extends _LoadingCardState<StorageHealthCard, StorageHealth> {
  bool _starting = false;

  @override
  Future<StorageHealth?> fetch() => widget.client.storageHealth();

  Future<void> _backup() async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _starting = true);
    String message;
    try {
      await widget.client.backupNow();
      message = 'Backup started. Refresh in a minute to see the result.';
    } on ApiException catch (e) {
      message = 'Could not start the backup. ${e.messageForUser()}';
    }
    if (!mounted) {
      return;
    }
    setState(() => _starting = false);
    messenger.showSnackBar(SnackBar(content: Text(message)));
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final health = data;
    // Hidden until the server confirms this account may see it.
    if (health == null && error == null) {
      return const SizedBox.shrink();
    }
    final small = Theme.of(context).textTheme.bodySmall;
    return frame(context, 'Storage health', [
      if (health != null) ...[
        Align(
          alignment: Alignment.centerLeft,
          child: StatusChip(
            level: health.needsAttention ? StatusLevel.near : StatusLevel.ok,
            label: health.needsAttention ? 'Needs attention' : 'OK',
          ),
        ),
        const SizedBox(height: 8),
        Text(
          'Database ${(health.sizeBytes / (1024 * 1024)).toStringAsFixed(1)} MB '
          '(${health.journalMode})',
        ),
        Text(
          'Write log backlog: ${health.walFrames} frames'
          '${health.walBusy ? ', blocked by a reader' : ''}',
        ),
        Text(health.backupSummary),
        if (health.lastBackupAt.isNotEmpty)
          Text('Last backup ${shortTime(health.lastBackupAt)}', style: small),
        if (health.restoreDetail.isNotEmpty)
          Text(health.restoreDetail, style: small),
        const SizedBox(height: 8),
        OutlinedButton.icon(
          key: const Key('storage-backup-now'),
          style: OutlinedButton.styleFrom(minimumSize: const Size(48, 48)),
          onPressed: _starting ? null : _backup,
          icon: const Icon(Icons.backup_outlined),
          label: Text(_starting ? 'Starting…' : 'Back up now'),
        ),
      ],
    ]);
  }
}
