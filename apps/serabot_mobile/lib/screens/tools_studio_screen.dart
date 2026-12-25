import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../integrity_models.dart';
import '../tools_studio_models.dart';
import '../widgets.dart';
import 'integrity_sheet.dart';

/// Custom Tools (`custom.<slug>`), Managed Python Workspace packages, and Custom
/// Remote HTTPS MCP Servers (server `0.75.0`, mobile parity `0.75.2`).
class ToolsStudioScreen extends StatefulWidget {
  const ToolsStudioScreen({super.key, required this.app, this.initialTab = 0});

  final AppState app;
  final int initialTab;

  @override
  State<ToolsStudioScreen> createState() => _ToolsStudioScreenState();
}

class _ToolsStudioScreenState extends State<ToolsStudioScreen> {
  List<CustomTool> _tools = const [];
  PythonWorkspaceStatus? _python;
  List<CustomMcpServer> _mcpServers = const [];
  List<IntegrityPin>? _integrityPins;
  bool _loading = true;
  bool _busy = false;
  String? _error;
  String? _integrityError;

  final _packagesCtrl = TextEditingController();

  @override
  void initState() {
    super.initState();
    _loadAll();
  }

  @override
  void dispose() {
    _packagesCtrl.dispose();
    super.dispose();
  }

  Future<void> _loadAll() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final results = await Future.wait([
        widget.app.client.listCustomTools(),
        widget.app.client.pythonStatus(),
        widget.app.client.listCustomMcpServers(),
      ]);
      if (!mounted) return;
      setState(() {
        _tools = results[0] as List<CustomTool>;
        _python = results[1] as PythonWorkspaceStatus;
        _mcpServers = results[2] as List<CustomMcpServer>;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _error = e.messageForUser());
      }
    }
    // Integrity loads on its own leg: an older server (404) or a failing
    // route must not blank the other tabs.
    await _loadIntegrity();
    if (mounted) {
      setState(() => _loading = false);
    }
  }

  Future<void> _loadIntegrity() async {
    try {
      final pins = await widget.app.client.marketplaceIntegrity();
      if (!mounted) return;
      setState(() {
        _integrityPins = pins;
        _integrityError = null;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _integrityError = e.messageForUser());
      }
    }
  }

  Future<void> _acceptIntegrityChange(IntegrityPin pin) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.acceptIntegrityChange(pin.id);
      await _loadIntegrity();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _blockIntegrityPin(IntegrityPin pin) async {
    final ok = await confirmAction(
      context,
      title: 'Block tool?',
      message:
          'Block "${pin.toolName}" on ${pin.serverUrl}? Bots cannot call it '
          'until you unblock it.',
      confirmLabel: 'Block',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.blockIntegrityPin(pin.id);
      await _loadIntegrity();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _unblockIntegrityPin(IntegrityPin pin) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.unblockIntegrityPin(pin.id);
      await _loadIntegrity();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _toggleTool(CustomTool tool, bool enabled) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.upsertCustomTool(tool.slug, {
        'name': tool.name,
        'description': tool.description,
        'kind': tool.kind,
        'config': tool.config,
        'parameters_schema': tool.parametersSchema,
        'read_only': tool.readOnly,
        'enabled': enabled,
      });
      await _loadAll();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _deleteTool(CustomTool tool) async {
    final ok = await confirmAction(
      context,
      title: 'Delete custom tool?',
      message: 'Remove custom.${tool.slug}?',
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deleteCustomTool(tool.slug);
      await _loadAll();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _testTool(CustomTool tool) async {
    final argsCtrl = TextEditingController(text: '{}');
    final raw = await showDialog<String>(
      context: context,
      builder: (d) => AlertDialog(
        title: Text('Test custom.${tool.slug}'),
        content: TextField(
          key: const Key('custom-tool-test-args'),
          controller: argsCtrl,
          minLines: 2,
          maxLines: 5,
          decoration: const InputDecoration(
            labelText: 'Arguments JSON',
            hintText: '{"query": "example"}',
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(d),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const Key('custom-tool-test-run-btn'),
            onPressed: () => Navigator.pop(d, argsCtrl.text),
            child: const Text('Run test'),
          ),
        ],
      ),
    );
    argsCtrl.dispose();
    if (raw == null || !mounted) return;

    Map<String, dynamic> args;
    try {
      final decoded = raw.trim().isEmpty ? const <String, dynamic>{} : jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) {
        throw const FormatException('Arguments must be a JSON object.');
      }
      args = decoded;
    } catch (_) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('Arguments must be a valid JSON object.')),
      );
      return;
    }

    setState(() => _busy = true);
    try {
      final res = await widget.app.client.testCustomTool(tool.slug, args);
      if (!mounted) return;
      await showDialog<void>(
        context: context,
        builder: (d) => AlertDialog(
          title: Text('custom.${tool.slug} result'),
          content: SingleChildScrollView(
            child: SelectableText(
              res.content.isNotEmpty
                  ? res.content
                  : (res.data == null ? '(no output)' : jsonEncode(res.data)),
              style: Theme.of(context)
                  .textTheme
                  .bodySmall
                  ?.copyWith(fontFamily: 'monospace'),
            ),
          ),
          actions: [
            FilledButton(
              onPressed: () => Navigator.pop(d),
              child: const Text('Close'),
            ),
          ],
        ),
      );
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openToolEditor({CustomTool? existing}) async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _CustomToolEditorSheet(
        client: widget.app.client,
        existing: existing,
      ),
    );
    if (saved == true) {
      await _loadAll();
    }
  }

  Future<void> _installPackages() async {
    final specs = _packagesCtrl.text
        .split(RegExp(r'[\s,]+'))
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty)
        .toList();
    setState(() => _busy = true);
    try {
      final next = await widget.app.client.installPythonPackages(specs);
      if (!mounted) return;
      _packagesCtrl.clear();
      setState(() => _python = next);
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            specs.isEmpty
                ? 'Python workspace verified.'
                : 'Installed: ${specs.join(", ")}',
          ),
        ),
      );
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openMcpEditor({CustomMcpServer? existing}) async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _CustomMcpEditorSheet(
        client: widget.app.client,
        existing: existing,
      ),
    );
    if (saved == true) {
      await _loadAll();
    }
  }

  Future<void> _deleteMcp(CustomMcpServer s) async {
    final ok = await confirmAction(
      context,
      title: 'Remove custom MCP server?',
      message: 'Remove "${s.name}" (${s.slug})?',
      confirmLabel: 'Remove',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deleteCustomMcpServer(s.slug);
      await _loadAll();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return DefaultTabController(
      length: 4,
      initialIndex: widget.initialTab.clamp(0, 3),
      child: Scaffold(
        appBar: AppBar(
          title: const Text('Tools Studio'),
          actions: [
            IconButton(
              tooltip: 'Refresh',
              onPressed: _loading || _busy ? null : _loadAll,
              icon: const Icon(Icons.refresh),
            ),
          ],
          bottom: const TabBar(
            isScrollable: true,
            tabs: [
              Tab(text: 'Custom Tools'),
              Tab(text: 'Python'),
              Tab(text: 'Custom MCP'),
              Tab(text: 'Integrity'),
            ],
          ),
        ),
        body: _loading
            ? const Center(child: CircularProgressIndicator())
            : Column(
                children: [
                  if (_error != null)
                    Padding(
                      padding: const EdgeInsets.all(12),
                      child: ErrorBanner(_error!, onRetry: _loadAll),
                    ),
                  Expanded(
                    child: TabBarView(
                      children: [
                        _customToolsTab(context, scheme),
                        _pythonTab(context, scheme),
                        _customMcpTab(context, scheme),
                        _integrityTab(context, scheme),
                      ],
                    ),
                  ),
                ],
              ),
      ),
    );
  }

  Widget _customToolsTab(BuildContext context, ColorScheme scheme) {
    return ListView(
      padding: const EdgeInsets.fromLTRB(12, 12, 12, 80),
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                'Per-user Python scripts and SSRF-pinned HTTPS webhooks.',
                style: Theme.of(context)
                    .textTheme
                    .bodySmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              ),
            ),
            const SizedBox(width: 8),
            FilledButton.icon(
              key: const Key('add-custom-tool-btn'),
              onPressed: _busy ? null : () => _openToolEditor(),
              icon: const Icon(Icons.add, size: 18),
              label: const Text('New tool'),
            ),
          ],
        ),
        const SizedBox(height: 12),
        if (_tools.isEmpty)
          const Padding(
            padding: EdgeInsets.only(top: 48),
            child: Center(child: Text('No custom tools created yet.')),
          ),
        for (final t in _tools)
          Card(
            key: Key('custom-tool-${t.slug}'),
            margin: const EdgeInsets.only(bottom: 10),
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          'custom.${t.slug}',
                          style: Theme.of(context)
                              .textTheme
                              .titleSmall
                              ?.copyWith(fontFamily: 'monospace'),
                        ),
                      ),
                      Switch(
                        value: t.enabled,
                        onChanged: _busy ? null : (v) => _toggleTool(t, v),
                      ),
                    ],
                  ),
                  Text(t.name, style: Theme.of(context).textTheme.bodyMedium),
                  if (t.description.isNotEmpty) ...[
                    const SizedBox(height: 4),
                    Text(
                      t.description,
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ],
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: [
                      Chip(label: Text(t.kind.toUpperCase())),
                      Chip(
                        label: Text(t.readOnly ? 'Read-only' : 'Approval-gated'),
                      ),
                    ],
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    children: [
                      TextButton.icon(
                        key: Key('test-custom-tool-${t.slug}'),
                        onPressed: _busy ? null : () => _testTool(t),
                        icon: const Icon(Icons.play_arrow_outlined, size: 18),
                        label: const Text('Test'),
                      ),
                      TextButton.icon(
                        onPressed:
                            _busy ? null : () => _openToolEditor(existing: t),
                        icon: const Icon(Icons.edit_outlined, size: 16),
                        label: const Text('Edit'),
                      ),
                      TextButton.icon(
                        onPressed: _busy ? null : () => _deleteTool(t),
                        icon: Icon(
                          Icons.delete_outline,
                          size: 16,
                          color: scheme.error,
                        ),
                        label: Text(
                          'Delete',
                          style: TextStyle(color: scheme.error),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }

  Widget _pythonTab(BuildContext context, ColorScheme scheme) {
    final py = _python;
    return ListView(
      padding: const EdgeInsets.all(14),
      children: [
        if (py == null)
          const Text('Python workspace status unavailable.')
        else ...[
          Card(
            key: const Key('python-status-card'),
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Icon(
                        py.ready ? Icons.check_circle : Icons.hourglass_empty,
                        color: py.ready ? scheme.primary : scheme.tertiary,
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          py.installing
                              ? 'Installing packages...'
                              : (py.ready
                                  ? 'Python workspace ready'
                                  : (py.enabled
                                      ? 'Python workspace not initialized'
                                      : 'Python workspace disabled')),
                          style: Theme.of(context).textTheme.titleSmall,
                        ),
                      ),
                    ],
                  ),
                  if (py.pythonVersion != null) ...[
                    const SizedBox(height: 4),
                    Text('Version: ${py.pythonVersion}'),
                  ],
                  if (py.error != null) ...[
                    const SizedBox(height: 6),
                    Text(py.error!, style: TextStyle(color: scheme.error)),
                  ],
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: [
                      Chip(
                        label: Text(
                          py.wheelOnly ? 'Binary wheels only' : 'Source builds allowed',
                        ),
                      ),
                      Chip(
                        label: Text(
                          py.blockNetwork
                              ? 'Network blocked in script runs'
                              : 'Network allowed',
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 12),
          if (py.allowDynamicPackages) ...[
            TextField(
              key: const Key('python-packages-input'),
              controller: _packagesCtrl,
              decoration: const InputDecoration(
                labelText: 'Install binary wheel packages (PEP 508)',
                hintText: 'e.g. scipy, seaborn>=0.13',
              ),
            ),
            const SizedBox(height: 8),
            FilledButton.icon(
              key: const Key('python-install-btn'),
              onPressed: _busy ? null : _installPackages,
              icon: const Icon(Icons.download_outlined),
              label: const Text('Install / Prepare Workspace'),
            ),
            const SizedBox(height: 14),
          ],
          Text(
            'Extra installed (${py.extraPackages.length})',
            style: Theme.of(context).textTheme.titleSmall,
          ),
          const SizedBox(height: 6),
          if (py.extraPackages.isEmpty)
            Text(
              'None installed beyond defaults.',
              style: Theme.of(context).textTheme.bodySmall,
            )
          else
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final p in py.extraPackages) Chip(label: Text(p)),
              ],
            ),
          const SizedBox(height: 14),
          Text(
            'Built-in libraries (${py.defaultPackages.length})',
            style: Theme.of(context).textTheme.titleSmall,
          ),
          const SizedBox(height: 6),
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [
              for (final p in py.defaultPackages) Chip(label: Text(p)),
            ],
          ),
        ],
      ],
    );
  }

  Widget _customMcpTab(BuildContext context, ColorScheme scheme) {
    return ListView(
      padding: const EdgeInsets.fromLTRB(12, 12, 12, 80),
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                'Remote HTTPS MCP servers scoped strictly to your account.',
                style: Theme.of(context)
                    .textTheme
                    .bodySmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              ),
            ),
            const SizedBox(width: 8),
            FilledButton.icon(
              key: const Key('add-custom-mcp-btn'),
              onPressed: _busy ? null : () => _openMcpEditor(),
              icon: const Icon(Icons.add, size: 18),
              label: const Text('Add server'),
            ),
          ],
        ),
        const SizedBox(height: 12),
        if (_mcpServers.isEmpty)
          const Padding(
            padding: EdgeInsets.only(top: 48),
            child: Center(child: Text('No custom HTTPS MCP servers added.')),
          ),
        for (final s in _mcpServers)
          Card(
            key: Key('custom-mcp-${s.slug}'),
            margin: const EdgeInsets.only(bottom: 10),
            child: ListTile(
              title: Text('${s.name} (${s.slug})'),
              subtitle: Text(
                '${s.url}\n${s.authHeader} ${s.authScheme}'
                '${s.hasApiKey ? ' \u00b7 API key saved' : ''}'
                '${s.enabled ? '' : ' \u00b7 Disabled'}',
              ),
              isThreeLine: true,
              trailing: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  IconButton(
                    tooltip: 'Edit',
                    icon: const Icon(Icons.edit_outlined),
                    onPressed: _busy ? null : () => _openMcpEditor(existing: s),
                  ),
                  IconButton(
                    tooltip: 'Delete',
                    icon: Icon(Icons.delete_outline, color: scheme.error),
                    onPressed: _busy ? null : () => _deleteMcp(s),
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }

  Widget _integrityTab(BuildContext context, ColorScheme scheme) {
    final pins = _integrityPins;
    return ListView(
      padding: const EdgeInsets.fromLTRB(12, 12, 12, 80),
      children: [
        Text(
          'Tool-schema integrity pins. When a marketplace MCP server changes '
          'a tool schema, the change is flagged until you accept it or block '
          'the tool.',
          style: Theme.of(context)
              .textTheme
              .bodySmall
              ?.copyWith(color: scheme.onSurfaceVariant),
        ),
        const SizedBox(height: 12),
        if (_integrityError != null) ...[
          ErrorBanner(_integrityError!, onRetry: _loadIntegrity),
          const SizedBox(height: 12),
        ],
        if (pins == null && _integrityError == null)
          const Padding(
            padding: EdgeInsets.only(top: 48),
            child: Center(
              child: Text(
                'This server does not expose tool-schema integrity yet.',
              ),
            ),
          )
        else if (pins != null && pins.isEmpty)
          const Padding(
            padding: EdgeInsets.only(top: 48),
            child: Center(child: Text('No tool schemas pinned yet.')),
          )
        else if (pins != null)
          for (final p in pins) _integrityCard(context, scheme, p),
      ],
    );
  }

  Widget _integrityCard(
    BuildContext context,
    ColorScheme scheme,
    IntegrityPin p,
  ) {
    return Card(
      key: Key('integrity-pin-${p.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    p.toolName.isEmpty ? '(unnamed tool)' : p.toolName,
                    style: Theme.of(context)
                        .textTheme
                        .titleSmall
                        ?.copyWith(fontFamily: 'monospace'),
                  ),
                ),
                IntegrityStatusBadge(
                  key: Key('integrity-badge-${p.id}'),
                  status: p.status,
                ),
              ],
            ),
            if (p.serverUrl.isNotEmpty) ...[
              const SizedBox(height: 4),
              Text(
                p.serverUrl,
                style: Theme.of(context)
                    .textTheme
                    .bodySmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              ),
            ],
            const SizedBox(height: 6),
            Text(
              'Pinned ${shortHash(p.schemaSha256)} · last seen ${shortHash(p.lastSchemaSha256)}',
              style: Theme.of(context).textTheme.labelSmall?.copyWith(
                    fontFamily: 'monospace',
                    color: scheme.onSurfaceVariant,
                  ),
            ),
            if (p.pinnedAt.isNotEmpty || p.lastSeenAt.isNotEmpty)
              Text(
                [
                  if (p.pinnedAt.isNotEmpty) 'pinned ${shortTime(p.pinnedAt)}',
                  if (p.lastSeenAt.isNotEmpty)
                    'seen ${shortTime(p.lastSeenAt)}',
                ].join(' · '),
                style: Theme.of(context)
                    .textTheme
                    .labelSmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              ),
            const SizedBox(height: 6),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                TextButton.icon(
                  key: Key('integrity-diff-${p.id}'),
                  onPressed:
                      _busy ? null : () => showSchemaDiffSheet(context, pin: p),
                  icon: const Icon(Icons.difference_outlined, size: 18),
                  label: const Text('Diff'),
                ),
                if (p.isChanged)
                  FilledButton.tonalIcon(
                    key: Key('integrity-accept-${p.id}'),
                    onPressed: _busy ? null : () => _acceptIntegrityChange(p),
                    icon: const Icon(Icons.check_circle_outline, size: 18),
                    label: const Text('Accept change'),
                  ),
                if (p.isBlocked)
                  FilledButton.tonalIcon(
                    key: Key('integrity-unblock-${p.id}'),
                    onPressed: _busy ? null : () => _unblockIntegrityPin(p),
                    icon: const Icon(Icons.lock_open_outlined, size: 18),
                    label: const Text('Unblock'),
                  )
                else if (!p.isRemoved)
                  TextButton.icon(
                    key: Key('integrity-block-${p.id}'),
                    onPressed: _busy ? null : () => _blockIntegrityPin(p),
                    icon: Icon(
                      Icons.block_outlined,
                      size: 18,
                      color: scheme.error,
                    ),
                    label: Text(
                      'Block tool',
                      style: TextStyle(color: scheme.error),
                    ),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _CustomToolEditorSheet extends StatefulWidget {
  const _CustomToolEditorSheet({required this.client, this.existing});

  final ApiClient client;
  final CustomTool? existing;

  @override
  State<_CustomToolEditorSheet> createState() => _CustomToolEditorSheetState();
}

class _CustomToolEditorSheetState extends State<_CustomToolEditorSheet> {
  late final TextEditingController _slug;
  late final TextEditingController _name;
  late final TextEditingController _desc;
  late final TextEditingController _script;
  late final TextEditingController _urlTemplate;
  String _kind = 'python';
  String _method = 'GET';
  bool _readOnly = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    _kind = e?.kind ?? 'python';
    _slug = TextEditingController(text: e?.slug ?? '');
    _name = TextEditingController(text: e?.name ?? '');
    _desc = TextEditingController(text: e?.description ?? '');
    _script = TextEditingController(
      text: e?.config['script']?.toString() ?? 'def run(args):\n    return {"ok": True}',
    );
    _urlTemplate = TextEditingController(
      text: e?.config['url_template']?.toString() ?? 'https://api.example.com/v1/item',
    );
    _method = e?.config['method']?.toString() ?? 'GET';
    _readOnly = e?.readOnly ?? true;
  }

  @override
  void dispose() {
    _slug.dispose();
    _name.dispose();
    _desc.dispose();
    _script.dispose();
    _urlTemplate.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    final slug = _slug.text.trim();
    final cfg = _kind == 'python'
        ? <String, dynamic>{'script': _script.text}
        : <String, dynamic>{
            'method': _method,
            'url_template': _urlTemplate.text.trim(),
          };
    try {
      await widget.client.upsertCustomTool(slug, {
        'name': _name.text.trim(),
        'description': _desc.text.trim(),
        'kind': _kind,
        'config': cfg,
        'parameters_schema': widget.existing?.parametersSchema ??
            const {'type': 'object', 'properties': {}, 'additionalProperties': true},
        'read_only': _readOnly,
        'enabled': widget.existing?.enabled ?? true,
      });
      if (!mounted) return;
      Navigator.of(context).pop(true);
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final inset = MediaQuery.viewInsetsOf(context).bottom;
    return Padding(
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + inset),
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              widget.existing == null
                  ? 'New custom tool'
                  : 'Edit custom.${widget.existing!.slug}',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 10),
            if (_error != null) ...[
              ErrorBanner(_error!),
              const SizedBox(height: 8),
            ],
            TextField(
              key: const Key('custom-tool-slug'),
              controller: _slug,
              enabled: widget.existing == null,
              decoration: const InputDecoration(
                labelText: 'Slug (2-40 lowercase chars, e.g. fx_rate)',
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              key: const Key('custom-tool-name'),
              controller: _name,
              decoration: const InputDecoration(labelText: 'Display name'),
            ),
            const SizedBox(height: 8),
            TextField(
              key: const Key('custom-tool-desc'),
              controller: _desc,
              decoration: const InputDecoration(labelText: 'Description'),
            ),
            const SizedBox(height: 8),
            SegmentedButton<String>(
              segments: const [
                ButtonSegment(value: 'python', label: Text('Python')),
                ButtonSegment(value: 'http', label: Text('HTTPS Webhook')),
              ],
              selected: {_kind},
              onSelectionChanged: (s) => setState(() => _kind = s.first),
            ),
            const SizedBox(height: 8),
            if (_kind == 'python')
              TextField(
                key: const Key('custom-tool-script'),
                controller: _script,
                minLines: 4,
                maxLines: 10,
                decoration: const InputDecoration(
                  labelText: 'Python script (defines run(args) -> dict)',
                  alignLabelWithHint: true,
                ),
              )
            else ...[
              SegmentedButton<String>(
                segments: const [
                  ButtonSegment(value: 'GET', label: Text('GET')),
                  ButtonSegment(value: 'POST', label: Text('POST')),
                ],
                selected: {_method},
                onSelectionChanged: (s) => setState(() => _method = s.first),
              ),
              const SizedBox(height: 8),
              TextField(
                key: const Key('custom-tool-url'),
                controller: _urlTemplate,
                decoration: const InputDecoration(
                  labelText: 'HTTPS URL template',
                ),
              ),
            ],
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: _readOnly,
              onChanged: (v) => setState(() => _readOnly = v),
              title: const Text('Read-only (no owner approval per call)'),
            ),
            const SizedBox(height: 10),
            Row(
              children: [
                const Spacer(),
                TextButton(
                  onPressed: _busy ? null : () => Navigator.of(context).pop(false),
                  child: const Text('Cancel'),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  key: const Key('custom-tool-save-btn'),
                  onPressed: _busy ? null : _save,
                  child: const Text('Save'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _CustomMcpEditorSheet extends StatefulWidget {
  const _CustomMcpEditorSheet({required this.client, this.existing});

  final ApiClient client;
  final CustomMcpServer? existing;

  @override
  State<_CustomMcpEditorSheet> createState() => _CustomMcpEditorSheetState();
}

class _CustomMcpEditorSheetState extends State<_CustomMcpEditorSheet> {
  late final TextEditingController _slug;
  late final TextEditingController _name;
  late final TextEditingController _url;
  late final TextEditingController _authHeader;
  late final TextEditingController _authScheme;
  final _apiKey = TextEditingController();
  bool _enabled = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    _slug = TextEditingController(text: e?.slug ?? '');
    _name = TextEditingController(text: e?.name ?? '');
    _url = TextEditingController(text: e?.url ?? 'https://');
    _authHeader = TextEditingController(text: e?.authHeader ?? 'Authorization');
    _authScheme = TextEditingController(text: e?.authScheme ?? 'Bearer');
    _enabled = e?.enabled ?? true;
  }

  @override
  void dispose() {
    _slug.dispose();
    _name.dispose();
    _url.dispose();
    _authHeader.dispose();
    _authScheme.dispose();
    _apiKey.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    final keyText = _apiKey.text.trim();
    try {
      await widget.client.upsertCustomMcpServer({
        'slug': _slug.text.trim(),
        'name': _name.text.trim(),
        'description': widget.existing?.description ?? '',
        'url': _url.text.trim(),
        'auth_header': _authHeader.text.trim().isEmpty
            ? 'Authorization'
            : _authHeader.text.trim(),
        'auth_scheme': _authScheme.text.trim().isEmpty
            ? 'Bearer'
            : _authScheme.text.trim(),
        if (keyText.isNotEmpty) 'api_key': keyText,
        'enabled': _enabled,
      });
      if (!mounted) return;
      Navigator.of(context).pop(true);
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _busy = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final inset = MediaQuery.viewInsetsOf(context).bottom;
    return Padding(
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + inset),
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              widget.existing == null
                  ? 'Add custom HTTPS MCP server'
                  : 'Edit ${widget.existing!.slug}',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 10),
            if (_error != null) ...[
              ErrorBanner(_error!),
              const SizedBox(height: 8),
            ],
            TextField(
              controller: _slug,
              enabled: widget.existing == null,
              decoration: const InputDecoration(labelText: 'Slug (2-40 chars)'),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _name,
              decoration: const InputDecoration(labelText: 'Name'),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _url,
              decoration: const InputDecoration(labelText: 'HTTPS MCP URL'),
            ),
            const SizedBox(height: 8),
            Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: _authHeader,
                    decoration: const InputDecoration(labelText: 'Auth header'),
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: TextField(
                    controller: _authScheme,
                    decoration: const InputDecoration(labelText: 'Auth scheme'),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _apiKey,
              obscureText: true,
              decoration: InputDecoration(
                labelText: widget.existing?.hasApiKey == true
                    ? 'Replace API key (leave blank to keep)'
                    : 'API key (write-only, sealed)',
              ),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: _enabled,
              onChanged: (v) => setState(() => _enabled = v),
              title: const Text('Enabled'),
            ),
            const SizedBox(height: 10),
            Row(
              children: [
                const Spacer(),
                TextButton(
                  onPressed: _busy ? null : () => Navigator.of(context).pop(false),
                  child: const Text('Cancel'),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  onPressed: _busy ? null : _save,
                  child: const Text('Save'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
