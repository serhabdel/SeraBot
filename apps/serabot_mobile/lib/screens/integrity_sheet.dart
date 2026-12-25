import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../integrity_models.dart';
import '../widgets.dart';

/// Colored status pill for one integrity pin: pinned (green), changed
/// (yellow), blocked (red), removed/unknown (neutral grey).
class IntegrityStatusBadge extends StatelessWidget {
  const IntegrityStatusBadge({super.key, required this.status});

  /// Raw status string from the pin (`pinned`/`changed`/`blocked`/`removed`).
  final String status;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final dark = Theme.of(context).brightness == Brightness.dark;
    final (String label, IconData icon, Color bg, Color fg) = switch (status) {
      'pinned' => (
        'Pinned',
        Icons.lock_outline,
        dark ? const Color(0xFF1B5E20) : const Color(0xFFC8E6C9),
        dark ? const Color(0xFFA5D6A7) : const Color(0xFF1B5E20),
      ),
      'changed' => (
        'Changed',
        Icons.warning_amber_outlined,
        dark ? const Color(0xFF6D4C00) : const Color(0xFFFFF3C4),
        dark ? const Color(0xFFFFE082) : const Color(0xFF6D4C00),
      ),
      'blocked' => (
        'Blocked',
        Icons.block_outlined,
        scheme.errorContainer,
        scheme.onErrorContainer,
      ),
      'removed' => (
        'Removed',
        Icons.delete_outline,
        scheme.surfaceContainerHighest,
        scheme.onSurfaceVariant,
      ),
      _ => (
        status.isEmpty ? 'Unknown' : status,
        Icons.help_outline,
        scheme.surfaceContainerHighest,
        scheme.onSurfaceVariant,
      ),
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(icon, size: 14, color: fg),
          const SizedBox(width: 4),
          Text(
            label,
            style: Theme.of(context).textTheme.labelSmall?.copyWith(
              color: fg,
              fontWeight: FontWeight.w700,
            ),
          ),
        ],
      ),
    );
  }
}

/// "abcdef123456…" — enough to tell two SHA-256 hashes apart at a glance.
String shortHash(String hash) {
  final t = hash.trim();
  if (t.length <= 13) return t;
  return '${t.substring(0, 12)}…';
}

/// Pretty-prints a schema body when it is valid JSON; raw text otherwise.
String prettySchemaJson(String text) {
  final t = text.trim();
  if (t.isEmpty) return '(no schema body)';
  try {
    return const JsonEncoder.withIndent('  ').convert(jsonDecode(t));
  } catch (_) {
    return t;
  }
}

/// Opens the schema diff bottom sheet for one pin: tabbed pinned vs last-seen
/// schema JSON.
Future<void> showSchemaDiffSheet(
  BuildContext context, {
  required IntegrityPin pin,
}) async {
  await showModalBottomSheet<void>(
    context: context,
    isScrollControlled: true,
    showDragHandle: true,
    useSafeArea: true,
    builder: (_) => SchemaDiffSheet(pin: pin),
  );
}

/// Tabbed old vs new tool schema for one integrity pin.
class SchemaDiffSheet extends StatelessWidget {
  const SchemaDiffSheet({super.key, required this.pin});

  final IntegrityPin pin;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return SizedBox(
      height: MediaQuery.sizeOf(context).height * 0.7,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    pin.toolName.isEmpty ? '(unnamed tool)' : pin.toolName,
                    style: Theme.of(context).textTheme.titleMedium?.copyWith(
                      fontFamily: 'monospace',
                    ),
                  ),
                ),
                IntegrityStatusBadge(status: pin.status),
              ],
            ),
            if (pin.serverUrl.isNotEmpty)
              Text(
                pin.serverUrl,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
            const SizedBox(height: 8),
            Text(
              'Pinned: ${shortHash(pin.schemaSha256)} · Last seen: ${shortHash(pin.lastSchemaSha256)}',
              key: const Key('schema-diff-hashes'),
              style: Theme.of(context).textTheme.labelSmall?.copyWith(
                fontFamily: 'monospace',
                color: scheme.onSurfaceVariant,
              ),
            ),
            if (pin.pinnedAt.isNotEmpty || pin.lastSeenAt.isNotEmpty)
              Text(
                [
                  if (pin.pinnedAt.isNotEmpty) 'pinned ${shortTime(pin.pinnedAt)}',
                  if (pin.lastSeenAt.isNotEmpty) 'seen ${shortTime(pin.lastSeenAt)}',
                ].join(' · '),
                style: Theme.of(context).textTheme.labelSmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
            const SizedBox(height: 12),
            Expanded(child: _tabbedSchemas(context)),
          ],
        ),
      ),
    );
  }

  Widget _tabbedSchemas(BuildContext context) {
    return DefaultTabController(
      length: 2,
      child: Column(
        children: [
          const TabBar(
            tabs: [
              Tab(text: 'Pinned schema'),
              Tab(text: 'Last seen schema'),
            ],
          ),
          Expanded(
            child: TabBarView(
              children: [
                _schemaPage(context, const Key('schema-diff-pinned'), prettySchemaJson(pin.schemaJson)),
                _schemaPage(context, const Key('schema-diff-last-seen'), prettySchemaJson(pin.lastSchemaJson)),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _schemaPage(BuildContext context, Key key, String text) {
    return SingleChildScrollView(
      key: key,
      padding: const EdgeInsets.all(12),
      child: SelectableText(
        text,
        style: Theme.of(context).textTheme.bodySmall?.copyWith(
          fontFamily: 'monospace',
        ),
      ),
    );
  }
}
