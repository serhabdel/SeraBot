import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../governance_models.dart';
import '../widgets.dart';

/// Reusable `/slash` Prompt Library (`GET/POST /v1/prompts`,
/// `DELETE /v1/prompts/{slash}`) — Mobile parity `0.75.3`.
class PromptsScreen extends StatefulWidget {
  const PromptsScreen({super.key, required this.app});

  final AppState app;

  @override
  State<PromptsScreen> createState() => _PromptsScreenState();
}

class _PromptsScreenState extends State<PromptsScreen> {
  List<PromptTemplate> _prompts = const [];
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
      final rows = await widget.app.client.listPrompts();
      if (!mounted) return;
      setState(() {
        _prompts = rows;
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

  Future<void> _deletePrompt(PromptTemplate tpl) async {
    final ok = await confirmAction(
      context,
      title: 'Delete prompt template?',
      message: 'Remove "/${tpl.slash}" (${tpl.title})?',
      confirmLabel: 'Delete',
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    try {
      await widget.app.client.deletePrompt(tpl.slash);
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

  Future<void> _openEditor({PromptTemplate? existing}) async {
    final saved = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      useSafeArea: true,
      builder: (_) => _PromptEditorSheet(
        client: widget.app.client,
        existing: existing,
      ),
    );
    if (saved == true) {
      await _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Prompt Library'),
        actions: [
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading || _busy ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      floatingActionButton: FloatingActionButton.extended(
        heroTag: null,
        key: const Key('add-prompt-btn'),
        onPressed: _busy ? null : () => _openEditor(),
        icon: const Icon(Icons.add),
        label: const Text('New template'),
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: _loading
            ? const Center(child: CircularProgressIndicator())
            : ListView(
                padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
                children: [
                  if (_error != null) ...[
                    ErrorBanner(_error!, onRetry: _load),
                    const SizedBox(height: 12),
                  ],
                  if (_prompts.isEmpty && _error == null)
                    const Padding(
                      padding: EdgeInsets.only(top: 64),
                      child: Center(
                        child: Text(
                          'No /slash prompt templates saved yet.',
                          textAlign: TextAlign.center,
                        ),
                      ),
                    ),
                  for (final tpl in _prompts)
                    Card(
                      key: Key('prompt-${tpl.slash}'),
                      margin: const EdgeInsets.only(bottom: 10),
                      child: Padding(
                        padding: const EdgeInsets.all(14),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Wrap(
                              spacing: 8,
                              crossAxisAlignment: WrapCrossAlignment.center,
                              children: [
                                Chip(label: Text('/${tpl.slash}')),
                                Text(
                                  tpl.title,
                                  style: Theme.of(context).textTheme.titleSmall,
                                ),
                                if (tpl.botName != null)
                                  Chip(label: Text('@${tpl.botName}')),
                              ],
                            ),
                            const SizedBox(height: 6),
                            Text(
                              tpl.body,
                              style: Theme.of(context).textTheme.bodySmall,
                            ),
                            const SizedBox(height: 6),
                            Row(
                              children: [
                                TextButton.icon(
                                  onPressed: _busy
                                      ? null
                                      : () => _openEditor(existing: tpl),
                                  icon: const Icon(Icons.edit_outlined, size: 16),
                                  label: const Text('Edit'),
                                ),
                                TextButton.icon(
                                  onPressed: _busy
                                      ? null
                                      : () => _deletePrompt(tpl),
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
              ),
      ),
    );
  }
}

class _PromptEditorSheet extends StatefulWidget {
  const _PromptEditorSheet({required this.client, this.existing});

  final ApiClient client;
  final PromptTemplate? existing;

  @override
  State<_PromptEditorSheet> createState() => _PromptEditorSheetState();
}

class _PromptEditorSheetState extends State<_PromptEditorSheet> {
  late final TextEditingController _slash;
  late final TextEditingController _title;
  late final TextEditingController _bot;
  late final TextEditingController _body;
  bool _saving = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    _slash = TextEditingController(text: e?.slash ?? '');
    _title = TextEditingController(text: e?.title ?? '');
    _bot = TextEditingController(text: e?.botName ?? '');
    _body = TextEditingController(text: e?.body ?? '');
  }

  @override
  void dispose() {
    _slash.dispose();
    _title.dispose();
    _bot.dispose();
    _body.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    final slash = _slash.text.trim().replaceFirst(RegExp(r'^/+'), '');
    try {
      await widget.client.upsertPrompt(
        slash: slash,
        title: _title.text.trim(),
        body: _body.text.trim(),
        botName: _bot.text.trim().isEmpty ? null : _bot.text.trim(),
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
          Text(
            widget.existing == null ? 'New prompt template' : 'Edit prompt template',
            style: Theme.of(context).textTheme.titleMedium,
          ),
          const SizedBox(height: 12),
          if (_error != null) ...[
            ErrorBanner(_error!),
            const SizedBox(height: 8),
          ],
          TextField(
            key: const Key('prompt-slash-field'),
            controller: _slash,
            decoration: const InputDecoration(
              labelText: 'Slash command (e.g. weekly-brief)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            key: const Key('prompt-title-field'),
            controller: _title,
            decoration: const InputDecoration(
              labelText: 'Title',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _bot,
            decoration: const InputDecoration(
              labelText: 'Preferred bot (optional)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            key: const Key('prompt-body-field'),
            controller: _body,
            maxLines: 3,
            decoration: const InputDecoration(
              labelText: 'Prompt body',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 14),
          FilledButton(
            key: const Key('prompt-save-btn'),
            onPressed: _saving ? null : _save,
            child: Text(_saving ? 'Saving...' : 'Save template'),
          ),
        ],
      ),
    );
  }
}
