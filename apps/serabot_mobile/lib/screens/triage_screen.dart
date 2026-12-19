import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../governance_models.dart';
import '../widgets.dart';

/// Unified Cross-Channel Triage Lane (`GET /v1/triage`,
/// `POST /v1/triage/{id}/snooze|archive`, `GET /v1/triage/trackers`) —
/// Mobile parity for Pillar 3 (`0.75.4`). The lane never sends anything;
/// replies still route through server-side approvals.
class TriageScreen extends StatefulWidget {
  const TriageScreen({super.key, required this.app});

  final AppState app;

  @override
  State<TriageScreen> createState() => _TriageScreenState();
}

class _TriageScreenState extends State<TriageScreen> {
  TriageFeed _feed = const TriageFeed();
  List<WaitReplyTracker> _trackers = const [];
  bool _loading = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final feed = await widget.app.client.listTriage();
      final trackers = await widget.app.client.listTriageTrackers();
      if (!mounted) return;
      setState(() {
        _feed = feed;
        _trackers = trackers;
        _loading = false;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _loading = false;
        });
      }
    }
  }

  Future<void> _snooze(TriageItem item) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.snoozeTriageItem(item.id, durationSeconds: 3600);
      if (!mounted) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(const SnackBar(content: Text('Snoozed for 1h.')));
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _archive(TriageItem item) async {
    final ok = await confirmAction(
      context,
      title: 'Archive triage item?',
      message: 'Remove "${item.subject}" from the triage lane?',
      confirmLabel: 'Archive',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.archiveTriageItem(item.id);
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(
          context,
        ).showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Triage'),
        actions: [
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading || _busy ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: _loading
            ? const Center(child: CircularProgressIndicator())
            : ListView(
                padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
                children: [
                  Text(
                    'One calm lane across Mail, WhatsApp and Telegram, sorted by urgency. Nothing sends from here.',
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
                  const SizedBox(height: 12),
                  _countChips(context),
                  const SizedBox(height: 12),
                  if (_error != null) ...[
                    ErrorBanner(_error!, onRetry: _load),
                    const SizedBox(height: 12),
                  ],
                  if (_feed.items.isEmpty && _error == null)
                    const Padding(
                      padding: EdgeInsets.only(top: 64),
                      child: Center(
                        child: Text(
                          'Inbox zero — nothing needs triage right now.',
                          textAlign: TextAlign.center,
                        ),
                      ),
                    ),
                  for (final item in _feed.items) _triageCard(context, item),
                  if (_trackers.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    Text(
                      'Wait-for-reply trackers',
                      style: Theme.of(context).textTheme.titleSmall,
                    ),
                    const SizedBox(height: 8),
                    for (final t in _trackers) _trackerCard(context, t),
                  ],
                ],
              ),
      ),
    );
  }

  Widget _countChips(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    Widget chip(String label, int count, Color bg, Color fg) {
      return Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
        decoration: BoxDecoration(
          color: bg,
          borderRadius: BorderRadius.circular(10),
        ),
        child: Text(
          '$label: $count',
          style: Theme.of(context).textTheme.labelSmall?.copyWith(
            color: fg,
            fontWeight: FontWeight.w700,
          ),
        ),
      );
    }

    return Wrap(
      spacing: 8,
      runSpacing: 8,
      children: [
        chip('Critical', _feed.critical, scheme.errorContainer, scheme.onErrorContainer),
        chip('Elevated', _feed.elevated, scheme.tertiaryContainer, scheme.onTertiaryContainer),
        chip('Standard', _feed.standard, scheme.surfaceContainerHighest, scheme.onSurfaceVariant),
      ],
    );
  }

  Widget _triageCard(BuildContext context, TriageItem item) {
    final scheme = Theme.of(context).colorScheme;
    final (String urgText, Color bg, Color fg) = switch (item.urgency) {
      'critical' => ('Critical', scheme.errorContainer, scheme.onErrorContainer),
      'elevated' => ('Elevated', scheme.tertiaryContainer, scheme.onTertiaryContainer),
      _ => ('Standard', scheme.surfaceContainerHighest, scheme.onSurfaceVariant),
    };
    return Card(
      key: Key('triage-${item.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                  decoration: BoxDecoration(
                    color: bg,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Text(
                    urgText,
                    style: Theme.of(context).textTheme.labelSmall?.copyWith(
                      color: fg,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                  decoration: BoxDecoration(
                    color: scheme.secondaryContainer,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Text(
                    _channelLabel(item.channel),
                    style: Theme.of(context).textTheme.labelSmall?.copyWith(
                      color: scheme.onSecondaryContainer,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            Text(
              item.subject.isEmpty ? '(no subject)' : item.subject,
              style: Theme.of(context).textTheme.titleSmall,
            ),
            if (item.snippet.isNotEmpty) ...[
              const SizedBox(height: 4),
              Text(
                item.snippet,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ],
            const SizedBox(height: 4),
            Text(
              item.sourceId,
              style: Theme.of(context).textTheme.labelSmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: 10),
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                TextButton.icon(
                  key: Key('triage-snooze-${item.id}'),
                  onPressed: _busy ? null : () => _snooze(item),
                  icon: const Icon(Icons.snooze_outlined, size: 18),
                  label: const Text('Snooze 1h'),
                ),
                const SizedBox(width: 8),
                FilledButton.tonalIcon(
                  key: Key('triage-archive-${item.id}'),
                  onPressed: _busy ? null : () => _archive(item),
                  icon: const Icon(Icons.archive_outlined, size: 18),
                  label: const Text('Archive'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _trackerCard(BuildContext context, WaitReplyTracker t) {
    final scheme = Theme.of(context).colorScheme;
    return Card(
      key: Key('tracker-${t.id}'),
      margin: const EdgeInsets.only(bottom: 8),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Row(
          children: [
            Icon(Icons.mark_email_unread_outlined, size: 18, color: scheme.onSurfaceVariant),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                '${_channelLabel(t.channel)} · ${t.sourceId} · ${t.status}',
                style: Theme.of(context).textTheme.bodySmall,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ],
        ),
      ),
    );
  }

  String _channelLabel(String channel) {
    switch (channel) {
      case 'mail':
        return 'Mail';
      case 'whatsapp':
        return 'WhatsApp';
      case 'telegram':
        return 'Telegram';
      default:
        return channel.isEmpty ? 'Unknown' : channel;
    }
  }
}
