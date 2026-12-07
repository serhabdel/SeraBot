import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../device.dart';
import '../governance_models.dart';
import '../widgets.dart';

/// Filterable UID-scoped Audit Trail with formula-safe RFC 4180 CSV export
/// (`GET /v1/audit`, `GET /v1/audit/export.csv`), mirroring Desktop AuditView.
class AuditScreen extends StatefulWidget {
  AuditScreen({super.key, required this.app, DeviceActions? device})
      : device = device ?? PlatformDeviceActions();

  final AppState app;
  final DeviceActions device;

  @override
  State<AuditScreen> createState() => _AuditScreenState();
}

class _AuditScreenState extends State<AuditScreen> {
  final _search = TextEditingController();
  Timer? _debounce;
  String _eventFilter = '';
  List<AuditEntryRecord> _entries = const [];
  bool _loading = true;
  bool _exporting = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _debounce?.cancel();
    _search.dispose();
    super.dispose();
  }

  void _onSearchChanged(String _) {
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 300), _load);
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final rows = await widget.app.client.listAudit(
        limit: 100,
        event: _eventFilter.isEmpty ? null : _eventFilter,
        query: _search.text.trim().isEmpty ? null : _search.text.trim(),
      );
      if (!mounted) return;
      setState(() {
        _entries = rows;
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

  Future<void> _exportCsv() async {
    setState(() => _exporting = true);
    try {
      final bytes = await widget.app.client.exportAuditCsv(
        limit: 500,
        event: _eventFilter.isEmpty ? null : _eventFilter,
        query: _search.text.trim().isEmpty ? null : _search.text.trim(),
      );
      await widget.device.shareFile('serabot-audit.csv', bytes);
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } catch (_) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('Could not share CSV export.')),
        );
      }
    } finally {
      if (mounted) setState(() => _exporting = false);
    }
  }

  String _formatDetails(Object? details) {
    if (details == null) return '';
    try {
      return const JsonEncoder.withIndent('  ').convert(details);
    } catch (_) {
      return details.toString();
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Audit Trail'),
        actions: [
          IconButton(
            key: const Key('audit-export-csv'),
            tooltip: 'Export CSV',
            onPressed: _exporting ? null : _exportCsv,
            icon: _exporting
                ? const SizedBox(
                    width: 18,
                    height: 18,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  )
                : const Icon(Icons.download_outlined),
          ),
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: ListView(
          padding: const EdgeInsets.all(12),
          children: [
            TextField(
              key: const Key('audit-search-input'),
              controller: _search,
              onChanged: _onSearchChanged,
              onSubmitted: (_) => _load(),
              decoration: InputDecoration(
                prefixIcon: const Icon(Icons.search),
                hintText: 'Filter audit events, tools, or details',
                suffixIcon: _search.text.isNotEmpty
                    ? IconButton(
                        icon: const Icon(Icons.clear),
                        onPressed: () {
                          _search.clear();
                          _load();
                        },
                      )
                    : null,
              ),
            ),
            const SizedBox(height: 10),
            SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Row(
                children: [
                  for (final f in auditCategoryFilters)
                    Padding(
                      padding: const EdgeInsets.only(right: 6),
                      child: ChoiceChip(
                        key: Key(
                          'audit-cat-${f.eventPrefix.isEmpty ? "all" : f.eventPrefix}',
                        ),
                        label: Text(f.label),
                        selected: _eventFilter == f.eventPrefix,
                        onSelected: (_) {
                          setState(() => _eventFilter = f.eventPrefix);
                          _load();
                        },
                      ),
                    ),
                ],
              ),
            ),
            const SizedBox(height: 10),
            if (_error != null) ...[
              ErrorBanner(_error!, onRetry: _load),
              const SizedBox(height: 10),
            ],
            if (_loading)
              const Padding(
                padding: EdgeInsets.only(top: 64),
                child: Center(child: CircularProgressIndicator()),
              )
            else if (_entries.isEmpty && _error == null)
              const Padding(
                padding: EdgeInsets.only(top: 64),
                child: Center(child: Text('No matching audit records.')),
              )
            else
              for (final entry in _entries)
                Card(
                  key: Key('audit-${entry.id}'),
                  margin: const EdgeInsets.only(bottom: 8),
                  child: Padding(
                    padding: const EdgeInsets.all(12),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Row(
                          children: [
                            Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 8,
                                vertical: 2,
                              ),
                              decoration: BoxDecoration(
                                color: Theme.of(context)
                                    .colorScheme
                                    .secondaryContainer,
                                borderRadius: BorderRadius.circular(8),
                              ),
                              child: Text(
                                entry.event,
                                style: Theme.of(context)
                                    .textTheme
                                    .labelSmall
                                    ?.copyWith(fontWeight: FontWeight.w700),
                              ),
                            ),
                            const Spacer(),
                            Text(
                              shortTime(entry.at),
                              style: Theme.of(context).textTheme.labelSmall,
                            ),
                          ],
                        ),
                        const SizedBox(height: 4),
                        Text(
                          [
                            if (entry.tool != null) 'tool: ${entry.tool}',
                            'actor: ${entry.actor}',
                          ].join(' \u00b7 '),
                          style: Theme.of(context).textTheme.bodySmall,
                        ),
                        if (entry.details != null)
                          ExpansionTile(
                            tilePadding: EdgeInsets.zero,
                            dense: true,
                            title: const Text('Details'),
                            children: [
                              Align(
                                alignment: Alignment.centerLeft,
                                child: SelectableText(
                                  _formatDetails(entry.details),
                                  style: Theme.of(context)
                                      .textTheme
                                      .bodySmall
                                      ?.copyWith(fontFamily: 'monospace'),
                                ),
                              ),
                            ],
                          ),
                      ],
                    ),
                  ),
                ),
          ],
        ),
      ),
    );
  }
}
