import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../chat_models.dart';
import '../widgets.dart';

/// Live Browser View (0.74.38): session list, social sign-in cards, SSE `/frames`
/// JPEG viewer + `/screenshot` fallback, Takeover/Handback, tap-to-click `/input`,
/// text/key input, tab switcher, reload, and JS dialog prompt.
class BrowserScreen extends StatefulWidget {
  const BrowserScreen({
    super.key,
    required this.app,
  });

  final AppState app;

  @override
  State<BrowserScreen> createState() => _BrowserScreenState();
}

class _BrowserScreenState extends State<BrowserScreen> {
  List<BrowserSessionInfo> _sessions = const [];
  List<BrowserSocialStatus> _social = const [];
  String? _selectedId;
  Uint8List? _frameBytes;
  bool _loading = true;
  String? _error;
  StreamSubscription<ServerEvent>? _frameSub;
  final _urlCtrl = TextEditingController();
  final _inputCtrl = TextEditingController();

  BrowserSessionInfo? get _active {
    if (_sessions.isEmpty) return null;
    for (final s in _sessions) {
      if (s.id == _selectedId) return s;
    }
    return _sessions.first;
  }

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _frameSub?.cancel();
    _urlCtrl.dispose();
    _inputCtrl.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final results = await Future.wait([
        widget.app.client.browserSessions(),
        widget.app.client.browserSocialStatus(),
      ]);
      if (!mounted) return;
      final sessions = results[0] as List<BrowserSessionInfo>;
      final social = results[1] as List<BrowserSocialStatus>;
      setState(() {
        _sessions = sessions;
        _social = social;
        _selectedId ??= sessions.isNotEmpty ? sessions.first.id : null;
        _loading = false;
      });
      final active = _active;
      if (active != null) {
        _urlCtrl.text = active.url;
        _subscribeFrames(active.id);
      }
    } on ApiException catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.messageForUser();
        _loading = false;
      });
    }
  }

  void _subscribeFrames(String sessionId) {
    _frameSub?.cancel();
    _fetchScreenshotFallback(sessionId);
    _frameSub = widget.app.client.browserSessionFrames(sessionId).listen(
      (event) {
        final b64 = (event.payload['frame'] ??
                event.payload['jpeg'] ??
                event.payload['data'] ??
                event.payload['image_b64'])
            as String?;
        if (b64 != null && b64.isNotEmpty && mounted) {
          try {
            setState(() => _frameBytes = base64Decode(b64));
          } catch (_) {}
        }
      },
      onError: (_) {
        if (mounted) _fetchScreenshotFallback(sessionId);
      },
    );
  }

  Future<void> _fetchScreenshotFallback(String sessionId) async {
    try {
      final bytes = await widget.app.client.browserSessionScreenshot(sessionId);
      if (bytes != null && bytes.isNotEmpty && mounted) {
        setState(() => _frameBytes = Uint8List.fromList(bytes));
      }
    } catch (_) {}
  }

  Future<void> _toggleTakeover(BrowserSessionInfo session) async {
    try {
      if (session.isUserControl) {
        await widget.app.client.browserSessionHandback(session.id);
      } else {
        await widget.app.client.browserSessionTakeover(session.id);
      }
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  Future<void> _sendTap(
    BrowserSessionInfo session,
    TapDownDetails details,
    BoxConstraints box,
  ) async {
    if (box.maxWidth <= 0 || box.maxHeight <= 0) return;
    final x = (details.localPosition.dx / box.maxWidth * session.viewportWidth)
        .round()
        .clamp(0, session.viewportWidth);
    final y = (details.localPosition.dy / box.maxHeight * session.viewportHeight)
        .round()
        .clamp(0, session.viewportHeight);
    try {
      await widget.app.client.browserSessionInput(session.id, {
        'kind': 'click',
        'x': x,
        'y': y,
      });
      await _fetchScreenshotFallback(session.id);
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  Future<void> _sendText(BrowserSessionInfo session) async {
    final text = _inputCtrl.text;
    if (text.isEmpty) return;
    try {
      await widget.app.client.browserSessionInput(session.id, {
        'kind': 'type',
        'text': text,
      });
      _inputCtrl.clear();
      await _fetchScreenshotFallback(session.id);
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  Future<void> _sendKey(BrowserSessionInfo session, String key) async {
    try {
      await widget.app.client.browserSessionInput(session.id, {
        'kind': 'key',
        'key': key,
      });
      await _fetchScreenshotFallback(session.id);
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  Future<void> _handleDialog(BrowserSessionInfo session, bool accept) async {
    String? promptText;
    if (accept && session.dialogKind == 'prompt') {
      final ctrl = TextEditingController();
      promptText = await showDialog<String>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('Browser prompt'),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (session.dialogMessage != null) Text(session.dialogMessage!),
              const SizedBox(height: 8),
              TextField(controller: ctrl, autofocus: true),
            ],
          ),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            FilledButton(
              onPressed: () => Navigator.pop(ctx, ctrl.text),
              child: const Text('OK'),
            ),
          ],
        ),
      );
      ctrl.dispose();
      if (promptText == null) return;
    }
    try {
      await widget.app.client.browserSessionDialog(
        session.id,
        accept: accept,
        promptText: promptText,
      );
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final active = _active;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Browser Live View'),
        actions: [
          if (active != null)
            FilledButton.tonal(
              key: const Key('browser-takeover-button'),
              onPressed: () => _toggleTakeover(active),
              child: Text(active.isUserControl ? 'Hand back' : 'Take over'),
            ),
          IconButton(
            tooltip: 'Refresh',
            onPressed: _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: _loading
          ? const Center(child: CircularProgressIndicator())
          : ListView(
              padding: const EdgeInsets.all(12),
              children: [
                if (_error != null) ...[
                  ErrorBanner(_error!, onRetry: _load),
                  const SizedBox(height: 8),
                ],
                if (_social.isNotEmpty) ...[
                  Text('Social sign-in',
                      style: Theme.of(context).textTheme.titleSmall),
                  const SizedBox(height: 6),
                  SizedBox(
                    height: 76,
                    child: ListView.separated(
                      scrollDirection: Axis.horizontal,
                      itemCount: _social.length,
                      separatorBuilder: (_, _) => const SizedBox(width: 8),
                      itemBuilder: (ctx, i) {
                        final s = _social[i];
                        return Card(
                          elevation: 0,
                          child: InkWell(
                            onTap: () async {
                              await widget.app.client
                                  .browserSocialOpen(s.platform);
                              await _load();
                            },
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                  horizontal: 12, vertical: 8),
                              child: Column(
                                mainAxisAlignment: MainAxisAlignment.center,
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(
                                    s.label.isNotEmpty ? s.label : s.platform,
                                    style: Theme.of(ctx).textTheme.labelLarge,
                                  ),
                                  Text(
                                    s.signedIn
                                        ? (s.account ?? 'Signed in')
                                        : 'Not signed in',
                                    style: Theme.of(ctx).textTheme.bodySmall,
                                  ),
                                ],
                              ),
                            ),
                          ),
                        );
                      },
                    ),
                  ),
                  const SizedBox(height: 12),
                ],
                if (_sessions.isEmpty)
                  const Padding(
                    padding: EdgeInsets.symmetric(vertical: 48),
                    child: Center(
                      child: Text(
                        'No active browser sessions. Ask a bot to open a page, or tap a social sign-in card above.',
                        textAlign: TextAlign.center,
                      ),
                    ),
                  )
                else ...[
                  if (_sessions.length > 1)
                    SingleChildScrollView(
                      scrollDirection: Axis.horizontal,
                      child: Row(
                        children: [
                          for (final s in _sessions)
                            Padding(
                              padding: const EdgeInsets.only(right: 6),
                              child: ChoiceChip(
                                label: Text(
                                    s.title.isNotEmpty ? s.title : s.id),
                                selected: active?.id == s.id,
                                onSelected: (_) {
                                  setState(() => _selectedId = s.id);
                                  _urlCtrl.text = s.url;
                                  _subscribeFrames(s.id);
                                },
                              ),
                            ),
                        ],
                      ),
                    ),
                  if (active != null) ...[
                    if (active.tabs.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.symmetric(vertical: 6),
                        child: SingleChildScrollView(
                          scrollDirection: Axis.horizontal,
                          child: Row(
                            children: [
                              for (final tab in active.tabs)
                                Padding(
                                  padding: const EdgeInsets.only(right: 6),
                                  child: ActionChip(
                                    avatar: Icon(
                                      Icons.tab,
                                      size: 14,
                                      color: tab.active
                                          ? Theme.of(context)
                                              .colorScheme
                                              .primary
                                          : null,
                                    ),
                                    label: Text(
                                      tab.title.isNotEmpty
                                          ? tab.title
                                          : tab.url,
                                      overflow: TextOverflow.ellipsis,
                                    ),
                                    onPressed: () async {
                                      await widget.app.client
                                          .browserSessionTabSwitch(
                                              active.id, tab.id);
                                      await _load();
                                    },
                                  ),
                                ),
                            ],
                          ),
                        ),
                      ),
                    Row(
                      children: [
                        Expanded(
                          child: TextField(
                            controller: _urlCtrl,
                            decoration: const InputDecoration(
                              hintText: 'https://...',
                              isDense: true,
                              border: OutlineInputBorder(),
                            ),
                            onSubmitted: (url) async {
                              await widget.app.client
                                  .browserSessionOpenUrl(active.id, url);
                              await _load();
                            },
                          ),
                        ),
                        IconButton(
                          tooltip: 'Reload',
                          icon: const Icon(Icons.refresh),
                          onPressed: () async {
                            if (_urlCtrl.text.trim().isNotEmpty) {
                              await widget.app.client.browserSessionOpenUrl(
                                  active.id, _urlCtrl.text.trim());
                            }
                            await _fetchScreenshotFallback(active.id);
                          },
                        ),
                      ],
                    ),
                    if (active.dialogMessage != null)
                      Card(
                        key: const Key('browser-dialog-banner'),
                        color: Theme.of(context).colorScheme.tertiaryContainer,
                        child: Padding(
                          padding: const EdgeInsets.all(10),
                          child: Row(
                            children: [
                              Expanded(child: Text(active.dialogMessage!)),
                              TextButton(
                                onPressed: () => _handleDialog(active, false),
                                child: const Text('Dismiss'),
                              ),
                              FilledButton(
                                onPressed: () => _handleDialog(active, true),
                                child: const Text('Accept'),
                              ),
                            ],
                          ),
                        ),
                      ),
                    const SizedBox(height: 8),
                    AspectRatio(
                      aspectRatio:
                          active.viewportWidth / active.viewportHeight,
                      child: LayoutBuilder(
                        builder: (ctx, box) => GestureDetector(
                          key: const Key('browser-live-viewport'),
                          onTapDown: (d) => _sendTap(active, d, box),
                          child: Container(
                            decoration: BoxDecoration(
                              color: Colors.black,
                              borderRadius: BorderRadius.circular(10),
                            ),
                            clipBehavior: Clip.antiAlias,
                            child: _frameBytes != null
                                ? Image.memory(
                                    _frameBytes!,
                                    fit: BoxFit.contain,
                                    gaplessPlayback: true,
                                  )
                                : const Center(
                                    child: Text(
                                      'Waiting for browser frame...',
                                      style: TextStyle(color: Colors.white70),
                                    ),
                                  ),
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(height: 8),
                    Row(
                      children: [
                        Expanded(
                          child: TextField(
                            key: const Key('browser-text-input'),
                            controller: _inputCtrl,
                            decoration: const InputDecoration(
                              hintText: 'Type into page...',
                              isDense: true,
                              border: OutlineInputBorder(),
                            ),
                            onSubmitted: (_) => _sendText(active),
                          ),
                        ),
                        IconButton(
                          tooltip: 'Send text',
                          icon: const Icon(Icons.send),
                          onPressed: () => _sendText(active),
                        ),
                        IconButton(
                          tooltip: 'Enter key',
                          icon: const Icon(Icons.keyboard_return),
                          onPressed: () => _sendKey(active, 'Enter'),
                        ),
                      ],
                    ),
                  ],
                ],
              ],
            ),
    );
  }
}
