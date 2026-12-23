import 'package:material_ui/material_ui.dart';

import '../abilities.dart';
import '../api_client.dart';
import '../app_state.dart';
import '../chat_models.dart';
import '../collections_models.dart';
import '../device.dart';
import '../models.dart';
import '../widgets.dart';
import 'bot_catalog_screen.dart';
import 'bot_library_screen.dart';

/// The user's bots (same `GET /v1/bots` as the desktop) and their settings.
class BotsScreen extends StatelessWidget {
  const BotsScreen({
    super.key,
    required this.app,
    required this.device,
    this.onQuickJump,
  });
  final AppState app;
  final DeviceActions device;
  final VoidCallback? onQuickJump;

  Future<void> _create(BuildContext context) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => const _NameDialog(),
    );
    if (name == null || !context.mounted) {
      return;
    }
    final messenger = ScaffoldMessenger.of(context);
    try {
      final id = await app.client.createNamedBot(name);
      await app.refreshBots();
      if (context.mounted) {
        _open(context, id);
      }
    } on ApiException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.messageForUser())));
    }
  }

  void _open(BuildContext context, String id) {
    Navigator.of(context).push(MaterialPageRoute<void>(
      builder: (_) => BotSettingsScreen(app: app, botId: id, device: device),
    ));
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: app,
      builder: (context, _) => Scaffold(
        appBar: AppBar(
          title: const Text('Bots'),
          actions: [
            IconButton(
              key: const Key('bots-catalog'),
              tooltip: 'Bot catalog',
              onPressed: () => Navigator.of(context).push(
                MaterialPageRoute<void>(
                  builder: (_) => BotCatalogScreen(app: app),
                ),
              ),
              icon: const Icon(Icons.library_add_outlined),
            ),
            if (onQuickJump != null)
              IconButton(
                tooltip: 'Quick Jump',
                onPressed: onQuickJump,
                icon: const Icon(Icons.bolt_rounded),
              ),
          ],
        ),
        floatingActionButton: FloatingActionButton.extended(
            heroTag: null,
          onPressed: () => _create(context),
          icon: const Icon(Icons.add),
          label: const Text('New bot'),
        ),
        body: RefreshIndicator(
          onRefresh: app.refreshBots,
          child: app.bots.isEmpty
              ? ListView(children: const [
                  SizedBox(height: 120),
                  Center(child: Text('No bots yet.')),
                ])
              : ListView(
                  padding: const EdgeInsets.only(bottom: 96),
                  children: [
                    for (final b in app.bots)
                      ListTile(
                        onTap: () => _open(context, b.id),
                        leading: SeraAvatar(
                          label: b.name,
                          emoji: b.avatar,
                          app: app,
                          id: b.id,
                          version: b.avatarVersion,
                        ),
                        title: Text(b.name),
                        subtitle: Text(
                          [
                            if (!b.enabled) 'Off',
                            if (b.model != null) b.model!,
                            if (b.description != null && b.description!.isNotEmpty)
                              b.description!,
                          ].join(' \u00b7 '),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: const Icon(Icons.chevron_right),
                      ),
                  ],
                ),
        ),
      ),
    );
  }
}

class _NameDialog extends StatefulWidget {
  const _NameDialog();
  @override
  State<_NameDialog> createState() => _NameDialogState();
}

class _NameDialogState extends State<_NameDialog> {
  final _c = TextEditingController();
  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('New bot'),
      content: TextField(
        controller: _c,
        autofocus: true,
        maxLength: 60,
        decoration: const InputDecoration(labelText: 'Name'),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(
          onPressed: () => Navigator.pop(context, _c.text.trim()),
          child: const Text('Create'),
        ),
      ],
    );
  }
}

/// Name, picture, instructions, model and abilities of one bot
/// (`GET/PUT /v1/bots/{id}`, `PUT /v1/bots/{id}/avatar`), plus its document
/// collection assignments (0.75.4: `GET/PUT /v1/collections/{id}/bots/{bot}`,
/// `POST /v1/collections/{id}/bots/{bot}/remove`).
class BotSettingsScreen extends StatefulWidget {
  const BotSettingsScreen({
    super.key,
    required this.app,
    required this.botId,
    required this.device,
  });
  final AppState app;
  final String botId;
  final DeviceActions device;

  @override
  State<BotSettingsScreen> createState() => _BotSettingsScreenState();
}

class _BotSettingsScreenState extends State<BotSettingsScreen> {
  final _name = TextEditingController();
  final _desc = TextEditingController();
  final _instr = TextEditingController();
  BotDetail? _detail;
  Catalog? _catalog;
  Selection? _model;
  bool _clearModel = false;
  List<String> _tools = [];
  bool _strictTools = false;
  List<String> _packs = [];
  bool _enabled = true;
  bool _loading = true;
  bool _saving = false;
  String? _error;
  int _avatarTick = 0;
  /// Null while unknown or when the server predates collections (404): the
  /// Collections section hides. Empty means the user has no collections yet.
  List<DocCollection>? _collections;
  /// Assigned collection id -> strict flag, for this bot.
  Map<String, bool> _collectionAssignments = {};
  bool _collectionsLoading = false;
  String? _collectionsError;
  final Set<String> _busyCollections = {};

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _name.dispose();
    _desc.dispose();
    _instr.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final d = await widget.app.client.botDetail(widget.botId);
      Catalog? cat;
      final firstChat = widget.app.conversations.where((c) => c.isChat);
      if (firstChat.isNotEmpty) {
        try {
          cat = await widget.app.client.models(firstChat.first.id);
        } on ApiException {
          cat = null;
        }
      }
      if (!mounted) {
        return;
      }
      setState(() {
        _detail = d;
        _catalog = cat;
        _name.text = d.displayName;
        _desc.text = d.description;
        _instr.text = d.instructions ?? '';
        _tools = List.of(d.tools);
        _strictTools = d.strictTools;
        _packs = List.of(d.packs);
        _enabled = d.enabled;
        _model = d.provider.isEmpty || d.model.isEmpty
            ? null
            : Selection(provider: d.provider, model: d.model);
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
    if (mounted && _detail != null) {
      await _loadCollections();
    }
  }

  /// The user's collections and this bot's assignments (0.75.4). The bot is
  /// keyed by its id slug, the name the fleet knows it by (e.g. `main`).
  Future<void> _loadCollections() async {
    setState(() {
      _collectionsLoading = true;
      _collectionsError = null;
    });
    try {
      final collections = await widget.app.client.collections();
      if (collections == null) {
        // Older server without the collections routes: hide the section.
        if (mounted) {
          setState(() {
            _collections = null;
            _collectionsLoading = false;
          });
        }
        return;
      }
      var assignments = const <BotCollectionAssignment>[];
      if (collections.isNotEmpty) {
        // The server ignores the collection id on this route and returns every
        // assignment of the bot; the path still requires one collection id.
        assignments = await widget.app.client.botCollectionAssignments(
          collections.first.id,
          widget.botId,
        );
      }
      if (!mounted) {
        return;
      }
      setState(() {
        _collections = collections;
        _collectionAssignments = {
          for (final a in assignments) a.collectionId: a.strict,
        };
        _collectionsLoading = false;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _collectionsError = e.messageForUser();
          _collectionsLoading = false;
        });
      }
    }
  }

  Future<void> _setCollectionAssigned(DocCollection c, bool assign) async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _busyCollections.add(c.id));
    try {
      if (assign) {
        final assignment = await widget.app.client.assignBotCollection(
          c.id,
          widget.botId,
          strict: _collectionAssignments[c.id] ?? false,
        );
        if (!mounted) {
          return;
        }
        setState(() => _collectionAssignments[c.id] = assignment.strict);
      } else {
        await widget.app.client.removeBotCollection(c.id, widget.botId);
        if (!mounted) {
          return;
        }
        setState(() => _collectionAssignments.remove(c.id));
      }
    } on ApiException catch (e) {
      if (mounted) {
        messenger.showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) {
        setState(() => _busyCollections.remove(c.id));
      }
    }
  }

  Future<void> _setCollectionStrict(DocCollection c, bool strict) async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _busyCollections.add(c.id));
    try {
      final assignment = await widget.app.client.assignBotCollection(
        c.id,
        widget.botId,
        strict: strict,
      );
      if (!mounted) {
        return;
      }
      setState(() => _collectionAssignments[c.id] = assignment.strict);
    } on ApiException catch (e) {
      if (mounted) {
        messenger.showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) {
        setState(() => _busyCollections.remove(c.id));
      }
    }
  }

  Future<void> _save() async {
    final d = _detail!;
    setState(() {
      _saving = true;
      _error = null;
    });
    final changedModel = _model != null &&
        (_model!.provider != d.provider || _model!.model != d.model);
    final body = botSettingsBody(
      displayName: _name.text.trim() != d.displayName ? _name.text : null,
      description: _desc.text != d.description ? _desc.text : null,
      instructions: _instr.text != (d.instructions ?? '') ? _instr.text : null,
      enabled: _enabled != d.enabled ? _enabled : null,
      model: changedModel ? (provider: _model!.provider, model: _model!.model) : null,
      clearModel: _clearModel,
      tools: _sameTools(_tools, d.tools) ? null : _tools,
      strictTools: _strictTools != d.strictTools ? _strictTools : null,
      packs: _sameTools(_packs, d.packs) ? null : _packs,
    );
    try {
      await widget.app.client.updateBot(widget.botId, body);
      await widget.app.refreshBots();
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('Saved')),
        );
        Navigator.of(context).pop();
      }
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _saving = false;
        });
      }
    }
  }

  bool _sameTools(List<String> a, List<String> b) =>
      a.length == b.length && a.toSet().containsAll(b);

  Future<void> _picture() async {
    try {
      final files = await widget.device.pickFiles(imagesOnly: true);
      if (files.isEmpty) {
        return;
      }
      await widget.app.client.setBotAvatar(widget.botId, files.first.bytes);
      await widget.app.refreshBots();
      if (mounted) {
        setState(() => _avatarTick++);
      }
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _error = e.messageForUser());
      }
    } catch (_) {
      // Picker cancelled.
    }
  }

  @override
  Widget build(BuildContext context) {
    final d = _detail;
    return Scaffold(
      appBar: AppBar(
        title: Text(d?.displayName ?? 'Bot'),
        actions: [
          if (d != null)
            TextButton(
              onPressed: _saving ? null : _save,
              child: const Text('Save'),
            ),
        ],
      ),
      body: _loading
          ? const Center(child: CircularProgressIndicator())
          : d == null
              ? Padding(
                  padding: const EdgeInsets.all(16),
                  child: ErrorBanner(_error ?? 'Could not load the bot.', onRetry: _load),
                )
              : ListView(
                  padding: const EdgeInsets.all(16),
                  children: [
                    if (_error != null) ...[
                      ErrorBanner(_error!),
                      const SizedBox(height: 12),
                    ],
                    Center(
                      child: Column(children: [
                        KeyedSubtree(
                          key: ValueKey(_avatarTick),
                          child: SeraAvatar(
                            label: d.displayName,
                            emoji: d.avatar,
                            app: widget.app,
                            id: d.id,
                            version: '${widget.app.botById(d.id)?.avatarVersion ?? ''}$_avatarTick',
                            radius: 36,
                          ),
                        ),
                        TextButton(
                          onPressed: _picture,
                          child: const Text('Change picture (PNG)'),
                        ),
                      ]),
                    ),
                    TextField(
                      controller: _name,
                      maxLength: 48,
                      decoration: const InputDecoration(labelText: 'Name'),
                    ),
                    const SizedBox(height: 8),
                    TextField(
                      controller: _desc,
                      maxLines: 3,
                      maxLength: 2000,
                      decoration: const InputDecoration(labelText: 'Description'),
                    ),
                    const SizedBox(height: 8),
                    TextField(
                      controller: _instr,
                      minLines: 4,
                      maxLines: 12,
                      decoration: const InputDecoration(
                        labelText: 'Instructions',
                        alignLabelWithHint: true,
                      ),
                    ),
                    SwitchListTile(
                      value: _enabled,
                      onChanged: (v) => setState(() => _enabled = v),
                      title: const Text('Enabled'),
                    ),
                    _modelPicker(context),
                    const SizedBox(height: 8),
                    SwitchListTile(
                      key: const Key('bot-strict-tools'),
                      value: _strictTools,
                      onChanged: (v) => setState(() => _strictTools = v),
                      title: const Text('Strict tools only'),
                      subtitle: const Text(
                        'Omit ambient shared & auto-loaded tools; allow only listed abilities and selected packs.',
                      ),
                    ),
                    const SizedBox(height: 8),
                    Text(
                      'Always-loaded tool packs',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 6),
                    Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (final pack in knownToolPacks)
                          FilterChip(
                            key: Key('bot-pack-$pack'),
                            label: Text(pack),
                            selected: _packs.contains(pack),
                            onSelected: (on) {
                              setState(() {
                                if (on) {
                                  if (!_packs.contains(pack)) {
                                    _packs = [..._packs, pack];
                                  }
                                } else {
                                  _packs = _packs.where((p) => p != pack).toList();
                                }
                              });
                            },
                          ),
                      ],
                    ),
                    const SizedBox(height: 12),
                    Text('Abilities', style: Theme.of(context).textTheme.titleMedium),
                    for (final a in abilities)
                      SwitchListTile(
                        value: a.isOn(_tools),
                        onChanged: (v) => setState(() => _tools = a.toggled(_tools, v)),
                        title: Text(a.label),
                        subtitle: Text(a.needs == null ? a.hint : '${a.hint}\nNeeds ${a.needs}.'),
                      ),
                    if (_collections != null || _collectionsError != null) ...[
                      const SizedBox(height: 12),
                      Text(
                        'Collections',
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      const SizedBox(height: 6),
                      Text(
                        'Indexed document collections this bot can search.',
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                      if (_collectionsLoading)
                        const Padding(
                          padding: EdgeInsets.symmetric(vertical: 8),
                          child: LinearProgressIndicator(),
                        ),
                      if (_collectionsError != null) ...[
                        const SizedBox(height: 6),
                        ErrorBanner(
                          _collectionsError!,
                          onRetry: _loadCollections,
                        ),
                      ],
                      if (!_collectionsLoading &&
                          _collectionsError == null &&
                          _collections != null &&
                          _collections!.isEmpty)
                        const Padding(
                          padding: EdgeInsets.symmetric(vertical: 8),
                          child: Text('No collections yet.'),
                        ),
                      for (final c in _collections ?? const <DocCollection>[]) ...[
                        CheckboxListTile(
                          key: Key('bot-collection-${c.id}'),
                          value: _collectionAssignments.containsKey(c.id),
                          onChanged: _busyCollections.contains(c.id)
                              ? null
                              : (v) => _setCollectionAssigned(c, v ?? false),
                          title: Text(c.name),
                          subtitle: Text(
                            c.description.isNotEmpty
                                ? c.description
                                : '${c.documentCount} documents',
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (_collectionAssignments.containsKey(c.id))
                          SwitchListTile(
                            key: Key('bot-collection-strict-${c.id}'),
                            dense: true,
                            contentPadding: const EdgeInsets.only(
                              left: 32,
                              right: 16,
                            ),
                            value: _collectionAssignments[c.id] ?? false,
                            onChanged: _busyCollections.contains(c.id)
                                ? null
                                : (v) => _setCollectionStrict(c, v),
                            title: const Text('Strict'),
                            subtitle: const Text(
                              'Only search inside assigned collections.',
                            ),
                          ),
                      ],
                    ],
                    Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: Text(
                        '${d.memoryCount} memories \u00b7 ${d.artifactCount} files',
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                    ),
                    ListTile(
                      key: const Key('bot-library'),
                      contentPadding: EdgeInsets.zero,
                      leading: const Icon(Icons.collections_outlined),
                      title: const Text('Library'),
                      subtitle: const Text(
                        'Files its bots made and files you uploaded',
                      ),
                      trailing: const Icon(Icons.chevron_right),
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => BotLibraryScreen(
                            app: widget.app,
                            botId: d.id,
                            botName: d.displayName,
                            device: widget.device,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
    );
  }

  Widget _modelPicker(BuildContext context) {
    final cat = _catalog;
    final current = _clearModel
        ? 'Default'
        : (_model == null ? 'Default' : '${_model!.provider} \u00b7 ${_model!.model}');
    return ListTile(
      contentPadding: EdgeInsets.zero,
      title: const Text('Model'),
      subtitle: Text(current),
      trailing: const Icon(Icons.expand_more),
      onTap: cat == null
          ? null
          : () async {
              final picked = await showModalBottomSheet<Selection?>(
                context: context,
                showDragHandle: true,
                isScrollControlled: true,
                builder: (ctx) => SafeArea(
                  child: ListView(shrinkWrap: true, children: [
                    ListTile(
                      title: const Text('Default'),
                      onTap: () => Navigator.pop(ctx, Selection.auto()),
                    ),
                    for (final p in cat.providers)
                      ExpansionTile(
                        title: Text(p.id),
                        children: [
                          for (final m in p.models)
                            ListTile(
                              dense: true,
                              title: Text(m),
                              onTap: () => Navigator.pop(
                                ctx,
                                Selection(provider: p.id, model: m),
                              ),
                            ),
                        ],
                      ),
                  ]),
                ),
              );
              if (picked == null) {
                return;
              }
              setState(() {
                if (picked.isAuto) {
                  _clearModel = true;
                  _model = null;
                } else {
                  _clearModel = false;
                  _model = picked;
                }
              });
            },
    );
  }
}
