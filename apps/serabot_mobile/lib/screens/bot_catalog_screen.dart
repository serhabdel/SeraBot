import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../health_models.dart';
import '../widgets.dart';

/// Ready-made bots the member can add to their team (`GET /v1/bots/catalog`).
class BotCatalogScreen extends StatefulWidget {
  const BotCatalogScreen({super.key, required this.app});
  final AppState app;

  @override
  State<BotCatalogScreen> createState() => _BotCatalogScreenState();
}

class _BotCatalogScreenState extends State<BotCatalogScreen> {
  List<CatalogBot>? _bots;
  bool _loading = true;
  bool _unsupported = false;
  String? _error;
  String? _adding;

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
      final bots = await widget.app.client.botCatalog();
      if (!mounted) {
        return;
      }
      setState(() {
        _bots = bots;
        _unsupported = bots == null;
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

  Future<void> _add(CatalogBot bot) async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _adding = bot.id);
    try {
      await widget.app.client.installCatalogBot(bot.id);
      await widget.app.refreshBots();
      messenger.showSnackBar(
        SnackBar(content: Text('${bot.label} was added to your bots.')),
      );
      if (mounted) {
        await _load();
      }
    } on ApiException catch (e) {
      messenger.showSnackBar(
        SnackBar(
          content: Text('Could not add ${bot.label}. ${e.messageForUser()}'),
        ),
      );
    } finally {
      if (mounted) {
        setState(() => _adding = null);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final bots = _bots ?? const <CatalogBot>[];
    return Scaffold(
      appBar: AppBar(title: const Text('Bot catalog')),
      body: RefreshIndicator(
        onRefresh: _load,
        child: ListView(
          padding: const EdgeInsets.all(12),
          children: [
            if (_loading) const LinearProgressIndicator(),
            if (_error != null) ErrorBanner(_error!, onRetry: _load),
            if (_unsupported)
              const Text(
                'This server does not have a bot catalog yet. Update the server.',
              ),
            if (_bots != null && bots.isEmpty)
              const Text('There are no ready-made bots on this server.'),
            for (final bot in bots)
              Card(
                key: Key('catalog-${bot.id}'),
                child: Padding(
                  padding: const EdgeInsets.all(12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Text(
                        bot.label,
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      if (bot.description.isNotEmpty) Text(bot.description),
                      const SizedBox(height: 8),
                      Align(
                        alignment: Alignment.centerRight,
                        child: bot.installed
                            ? Text(
                                bot.enabled
                                    ? 'On your team'
                                    : 'On your team, turned off',
                              )
                            : FilledButton.tonal(
                                style: FilledButton.styleFrom(
                                  minimumSize: const Size(48, 48),
                                ),
                                onPressed: _adding == null
                                    ? () => _add(bot)
                                    : null,
                                child: Text(
                                  _adding == bot.id ? 'Adding…' : 'Add',
                                  semanticsLabel: _adding == bot.id
                                      ? 'Adding ${bot.label}'
                                      : 'Add ${bot.label}',
                                ),
                              ),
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
