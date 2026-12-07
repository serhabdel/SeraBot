import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../governance_models.dart';
import '../widgets.dart';

/// UID-scoped Memory Hub & Review Queue (`GET/POST/DELETE /v1/memories*` +
/// `GET/POST /v1/memory/review*`) — Mobile parity `0.75.3`.
class MemoryScreen extends StatefulWidget {
  const MemoryScreen({
    super.key,
    required this.app,
    this.initialTab = 0,
  });

  final AppState app;
  final int initialTab;

  @override
  State<MemoryScreen> createState() => _MemoryScreenState();
}

class _MemoryScreenState extends State<MemoryScreen> {
  final TextEditingController _search = TextEditingController();
  List<MemoryRecord> _memories = const [];
  List<MemoryReviewCandidate> _candidates = const [];
  String _statusFilter = 'active';
  bool _loading = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final results = await Future.wait([
        widget.app.client.listMemories(
          status: _statusFilter,
          query: _search.text,
        ),
        widget.app.client.listMemoryReview(),
      ]);
      if (!mounted) return;
      setState(() {
        _memories = results[0] as List<MemoryRecord>;
        _candidates = results[1] as List<MemoryReviewCandidate>;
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

  Future<void> _deleteMemory(MemoryRecord mem) async {
    final ok = await confirmAction(
      context,
      title: 'Delete memory?',
      message: mem.content,
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deleteMemory(mem.id);
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _applyReview(String id, String action) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.applyMemoryReview(id, action);
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openAddMemory() async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _AddMemorySheet(client: widget.app.client),
    );
    if (saved == true) {
      await _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    final initial = widget.initialTab.clamp(0, 1);
    return DefaultTabController(
      length: 2,
      initialIndex: initial,
      child: Scaffold(
        appBar: AppBar(
          title: const Text('Memory Hub'),
          actions: [
            IconButton(
              tooltip: 'Refresh',
              onPressed: _loading || _busy ? null : _load,
              icon: const Icon(Icons.refresh),
            ),
          ],
          bottom: TabBar(
            tabs: [
              const Tab(text: 'Memories'),
              Tab(
                text: _candidates.isEmpty
                    ? 'Review Queue'
                    : 'Review (${_candidates.length})',
              ),
            ],
          ),
        ),
        floatingActionButton: FloatingActionButton.extended(
          heroTag: null,
          key: const Key('add-memory-btn'),
          onPressed: _busy ? null : _openAddMemory,
          icon: const Icon(Icons.add),
          label: const Text('Remember'),
        ),
        body: _loading
            ? const Center(child: CircularProgressIndicator())
            : TabBarView(
                children: [
                  _memoriesTab(context),
                  _reviewTab(context),
                ],
              ),
      ),
    );
  }

  Widget _memoriesTab(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
        children: [
          TextField(
            key: const Key('memory-search-field'),
            controller: _search,
            decoration: InputDecoration(
              hintText: 'Search memories...',
              prefixIcon: const Icon(Icons.search),
              border: const OutlineInputBorder(),
              isDense: true,
              suffixIcon: IconButton(
                tooltip: 'Search',
                onPressed: _load,
                icon: const Icon(Icons.arrow_forward),
              ),
            ),
            onSubmitted: (_) => _load(),
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 6,
            children: [
              for (final s in const ['active', 'pending', 'superseded', 'all'])
                ChoiceChip(
                  label: Text(s),
                  selected: _statusFilter == s,
                  onSelected: (_) {
                    setState(() => _statusFilter = s);
                    _load();
                  },
                ),
            ],
          ),
          const SizedBox(height: 10),
          if (_error != null) ...[
            ErrorBanner(_error!, onRetry: _load),
            const SizedBox(height: 12),
          ],
          if (_memories.isEmpty && _error == null)
            const Padding(
              padding: EdgeInsets.only(top: 48),
              child: Center(child: Text('No memories match this filter.')),
            ),
          for (final mem in _memories)
            Card(
              key: Key('memory-${mem.id}'),
              margin: const EdgeInsets.only(bottom: 10),
              child: Padding(
                padding: const EdgeInsets.all(14),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 6,
                      children: [
                        Chip(label: Text(mem.kind)),
                        Chip(label: Text(mem.status)),
                        if (mem.scope.isNotEmpty) Chip(label: Text(mem.scope)),
                        if (mem.pinned) const Chip(label: Text('Pinned')),
                      ],
                    ),
                    const SizedBox(height: 6),
                    Text(mem.content),
                    const SizedBox(height: 6),
                    Align(
                      alignment: Alignment.centerRight,
                      child: TextButton.icon(
                        onPressed: _busy ? null : () => _deleteMemory(mem),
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
                    ),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _reviewTab(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
        children: [
          if (_error != null) ...[
            ErrorBanner(_error!, onRetry: _load),
            const SizedBox(height: 12),
          ],
          if (_candidates.isEmpty && _error == null)
            const Padding(
              padding: EdgeInsets.only(top: 64),
              child: Center(child: Text('Memory review queue is clear.')),
            ),
          for (final c in _candidates)
            Card(
              key: Key('review-${c.id}'),
              margin: const EdgeInsets.only(bottom: 10),
              child: Padding(
                padding: const EdgeInsets.all(14),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 6,
                      children: [
                        Chip(label: Text(c.reason)),
                        Chip(label: Text(c.kind)),
                      ],
                    ),
                    const SizedBox(height: 6),
                    Text(
                      c.content,
                      style: Theme.of(context).textTheme.bodyMedium,
                    ),
                    if (c.detail.isNotEmpty) ...[
                      const SizedBox(height: 4),
                      Text(
                        c.detail,
                        style: Theme.of(context)
                            .textTheme
                            .bodySmall
                            ?.copyWith(color: scheme.onSurfaceVariant),
                      ),
                    ],
                    if (c.similarContent != null) ...[
                      const SizedBox(height: 6),
                      Container(
                        padding: const EdgeInsets.all(8),
                        decoration: BoxDecoration(
                          color: scheme.surfaceContainerHighest,
                          borderRadius: BorderRadius.circular(8),
                        ),
                        child: Text(
                          'Similar: ${c.similarContent}',
                          style: Theme.of(context).textTheme.bodySmall,
                        ),
                      ),
                    ],
                    const SizedBox(height: 8),
                    Wrap(
                      spacing: 8,
                      children: [
                        FilledButton(
                          key: Key('review-keep-${c.id}'),
                          onPressed:
                              _busy ? null : () => _applyReview(c.id, 'keep'),
                          child: const Text('Keep'),
                        ),
                        if (c.similarTo != null)
                          OutlinedButton(
                            key: Key('review-merge-${c.id}'),
                            onPressed: _busy
                                ? null
                                : () =>
                                    _applyReview(c.id, 'merge_into:${c.similarTo}'),
                            child: const Text('Merge'),
                          ),
                        TextButton(
                          key: Key('review-delete-${c.id}'),
                          onPressed: _busy
                              ? null
                              : () => _applyReview(c.id, 'delete'),
                          child: Text(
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
      ),
    );
  }
}

class _AddMemorySheet extends StatefulWidget {
  const _AddMemorySheet({required this.client});
  final ApiClient client;

  @override
  State<_AddMemorySheet> createState() => _AddMemorySheetState();
}

class _AddMemorySheetState extends State<_AddMemorySheet> {
  final TextEditingController _content = TextEditingController();
  String _kind = 'fact';
  bool _saving = false;
  String? _error;

  @override
  void dispose() {
    _content.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await widget.client.addMemory(
        kind: _kind,
        content: _content.text.trim(),
      );
      if (mounted) Navigator.of(context).pop(true);
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _saving = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final bottom = MediaQuery.viewInsetsOf(context).bottom;
    return Padding(
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + bottom),
      child: ListView(
        shrinkWrap: true,
        children: [
          Text('Remember fact', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 12),
          if (_error != null) ...[
            ErrorBanner(_error!),
            const SizedBox(height: 8),
          ],
          SegmentedButton<String>(
            segments: const [
              ButtonSegment(value: 'fact', label: Text('Fact')),
              ButtonSegment(value: 'preference', label: Text('Preference')),
              ButtonSegment(value: 'project', label: Text('Project')),
            ],
            selected: {_kind},
            onSelectionChanged: (s) => setState(() => _kind = s.first),
          ),
          const SizedBox(height: 10),
          TextField(
            key: const Key('memory-content-field'),
            controller: _content,
            maxLines: 3,
            decoration: const InputDecoration(
              labelText: 'Memory content',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 14),
          FilledButton(
            key: const Key('memory-save-btn'),
            onPressed: _saving ? null : _save,
            child: Text(_saving ? 'Saving...' : 'Save memory'),
          ),
        ],
      ),
    );
  }
}
